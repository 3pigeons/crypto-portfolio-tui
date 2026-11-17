//! Directly owned Uniswap v3 position NFTs and explicitly identified v2 pairs.
//! NFT enumeration and ownership, pool state, principal, and fees all use B.
use super::{Leg, ProtocolPosition, ProtocolRead, address, call, decode, math};
use crate::chains::{
    bsc::deployments,
    evm::{Evm, abi::ERC20, bootstrap::Registry, rpc::Block},
};
use alloy_primitives::{
    Address, U256,
    aliases::{I24, U160},
};
use alloy_sol_types::sol;
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

pub const V3_MANAGER: &str = "0xc36442b4a4522e871399cd717abdd847ab11fe88";
pub const V3_FACTORY: &str = "0x1f98431c8ad98523631ae4a59f267346ea31f984";
pub const V2_FACTORY: &str = "0x5c69bee701ef814a2b6a3edd4b1652cb9cc5aa6f";

sol! {
    interface PositionManager {
        function factory() external view returns (address);
        function balanceOf(address wallet) external view returns (uint256);
        function tokenOfOwnerByIndex(address wallet, uint256 index) external view returns (uint256);
        function ownerOf(uint256 tokenId) external view returns (address);
        function positions(uint256 tokenId) external view returns (
            uint96 nonce, address operator, address token0, address token1, uint24 fee,
            int24 tickLower, int24 tickUpper, uint128 liquidity, uint256 feeGrowthInside0LastX128,
            uint256 feeGrowthInside1LastX128, uint128 tokensOwed0, uint128 tokensOwed1
        );
    }
    interface PancakePoolV3 {
        function slot0() external view returns (uint160 sqrtPriceX96, int24 tick, uint16 observationIndex, uint16 observationCardinality, uint16 observationCardinalityNext, uint32 feeProtocol, bool unlocked);
    }
    interface MasterChefV3 {
        function nonfungiblePositionManager() external view returns (address);
        function userPositionInfos(uint256 tokenId) external view returns (uint128 liquidity, uint128 boostLiquidity, int24 tickLower, int24 tickUpper, uint256 rewardGrowthInside, uint256 reward, address user, uint256 pid, uint256 boostMultiplier);
    }
    interface FactoryV3 { function getPool(address token0, address token1, uint24 fee) external view returns (address); }
    interface PoolV3 {
        function slot0() external view returns (uint160 sqrtPriceX96, int24 tick, uint16 observationIndex, uint16 observationCardinality, uint16 observationCardinalityNext, uint8 feeProtocol, bool unlocked);
        function feeGrowthGlobal0X128() external view returns (uint256);
        function feeGrowthGlobal1X128() external view returns (uint256);
        function ticks(int24 tick) external view returns (uint128 liquidityGross, int128 liquidityNet, uint256 feeGrowthOutside0X128, uint256 feeGrowthOutside1X128, int56 tickCumulativeOutside, uint160 secondsPerLiquidityOutsideX128, uint32 secondsOutside, bool initialized);
    }
    interface FactoryV2 {
        function getPair(address token0, address token1) external view returns (address);
        function feeTo() external view returns (address);
    }
    interface PairV2 {
        function factory() external view returns (address);
        function token0() external view returns (address);
        function token1() external view returns (address);
        function totalSupply() external view returns (uint256);
        function kLast() external view returns (uint256);
        function getReserves() external view returns (uint112 reserve0, uint112 reserve1, uint32 blockTimestampLast);
    }
}

struct Nft {
    wallet: usize,
    id: U256,
    position: PositionManager::positionsReturn,
    farm: bool,
}
struct Pool {
    address: String,
    slot: PoolSlot,
    global: [U256; 2],
    ticks: BTreeMap<i32, PoolV3::ticksReturn>,
}

struct PoolSlot {
    sqrt_price_x96: U160,
    tick: I24,
}
#[derive(Clone, Copy)]
enum V3Protocol {
    Uniswap,
    PancakeSwap,
}

impl Evm {
    pub(super) async fn read_uniswap_v3(
        &self,
        block: &Block,
        registry: &mut Registry,
    ) -> Result<ProtocolRead> {
        self.read_v3_positions(V3Protocol::Uniswap, block, registry)
            .await
    }
    pub(super) async fn read_pancakeswap_v3(
        &self,
        block: &Block,
        registry: &mut Registry,
    ) -> Result<ProtocolRead> {
        self.read_v3_positions(V3Protocol::PancakeSwap, block, registry)
            .await
    }
    async fn read_v3_positions(
        &self,
        dex: V3Protocol,
        block: &Block,
        registry: &mut Registry,
    ) -> Result<ProtocolRead> {
        let (manager, factory, protocol, chef) = match dex {
            V3Protocol::Uniswap => (
                self.network.v3_manager(),
                self.network.v3_factory(),
                "Uniswap v3",
                None,
            ),
            V3Protocol::PancakeSwap => (
                deployments::PANCAKE_V3_MANAGER,
                deployments::PANCAKE_V3_FACTORY,
                "PancakeSwap v3",
                Some(deployments::PANCAKE_MASTER_CHEF),
            ),
        };
        let mut calls = vec![call(manager, PositionManager::factoryCall {})?];
        if let Some(chef) = chef {
            calls.push(call(chef, MasterChefV3::nonfungiblePositionManagerCall {})?);
        }
        let mut custodians = Vec::new();
        for (wallet, owner) in self.config.wallets.iter().enumerate() {
            for (custodian, farm) in
                std::iter::once((manager, false)).chain(chef.map(|chef| (chef, true)))
            {
                calls.push(call(
                    custodian,
                    PositionManager::balanceOfCall {
                        wallet: Address::from_str(&owner.address)?,
                    },
                )?);
                custodians.push((wallet, custodian, farm));
            }
        }
        let counts = self.multicall(&calls, block).await?;
        ensure!(
            address(decode::<PositionManager::factoryCall>(&counts[0])?) == factory,
            "{protocol} factory mismatch"
        );
        if chef.is_some() {
            ensure!(
                address(decode::<MasterChefV3::nonfungiblePositionManagerCall>(
                    &counts[1]
                )?) == manager,
                "PancakeSwap farm NFT manager mismatch"
            );
        }
        calls.clear();
        let mut owners = Vec::new();
        let mut per_wallet = vec![U256::ZERO; self.config.wallets.len()];
        for ((wallet, custodian, farm), result) in custodians
            .into_iter()
            .zip(counts.iter().skip(1 + usize::from(chef.is_some())))
        {
            let count = decode::<PositionManager::balanceOfCall>(result)?;
            per_wallet[wallet] = per_wallet[wallet]
                .checked_add(count)
                .context("V3 NFT count overflow")?;
            ensure!(
                per_wallet[wallet] <= U256::from(self.config.protocols.max_positions_per_wallet),
                "{protocol} NFT count exceeds max_positions_per_wallet"
            );
            for index in 0..count.to::<usize>() {
                calls.push(call(
                    custodian,
                    PositionManager::tokenOfOwnerByIndexCall {
                        wallet: Address::from_str(&self.config.wallets[wallet].address)?,
                        index: U256::from(index),
                    },
                )?);
                owners.push((wallet, farm));
            }
        }
        let ids = self.multicall(&calls, block).await?;
        calls.clear();
        let mut inventory = Vec::new();
        let mut seen = BTreeSet::new();
        for ((wallet, farm), result) in owners.into_iter().zip(ids) {
            let id = decode::<PositionManager::tokenOfOwnerByIndexCall>(&result)?;
            ensure!(
                id != U256::ZERO && seen.insert(id),
                "Invalid/duplicate {protocol} NFT in wallet/farm enumeration"
            );
            calls.push(call(manager, PositionManager::ownerOfCall { tokenId: id })?);
            calls.push(call(
                manager,
                PositionManager::positionsCall { tokenId: id },
            )?);
            if farm {
                calls.push(call(
                    chef.expect("farm configured"),
                    MasterChefV3::userPositionInfosCall { tokenId: id },
                )?);
            }
            inventory.push((wallet, id, farm));
        }
        let states = self.multicall(&calls, block).await?;
        let mut states = states.iter();
        let mut nfts = Vec::new();
        let mut pool_keys = BTreeMap::new();
        for (wallet, id, farm) in inventory {
            let owner =
                decode::<PositionManager::ownerOfCall>(states.next().expect("complete batch"))?;
            let expected_owner = if farm {
                chef.expect("farm configured")
            } else {
                &self.config.wallets[wallet].address
            };
            ensure!(
                address(owner) == expected_owner,
                "{protocol} NFT ownership mismatch"
            );
            let position =
                decode::<PositionManager::positionsCall>(states.next().expect("complete batch"))?;
            if farm {
                let staked = decode::<MasterChefV3::userPositionInfosCall>(
                    states.next().expect("complete batch"),
                )?;
                ensure!(
                    address(staked.user) == self.config.wallets[wallet].address
                        && staked.liquidity == position.liquidity
                        && staked.tickLower == position.tickLower
                        && staked.tickUpper == position.tickUpper
                        && staked.pid != U256::ZERO,
                    "PancakeSwap farm beneficiary/position mismatch"
                );
            }
            ensure!(
                position.token0 != Address::ZERO && position.token0 < position.token1,
                "Invalid {protocol} NFT token pair"
            );
            ensure!(
                position.tickLower < position.tickUpper,
                "Invalid {protocol} NFT tick range"
            );
            if position.liquidity == 0 && position.tokensOwed0 == 0 && position.tokensOwed1 == 0 {
                continue;
            }
            pool_keys
                .entry((position.token0, position.token1, position.fee))
                .or_insert_with(BTreeSet::new)
                .extend([position.tickLower.as_i32(), position.tickUpper.as_i32()]);
            nfts.push(Nft {
                wallet,
                id,
                farm,
                position,
            });
        }
        calls.clear();
        for (token0, token1, fee) in pool_keys.keys() {
            calls.push(call(
                factory,
                FactoryV3::getPoolCall {
                    token0: *token0,
                    token1: *token1,
                    fee: *fee,
                },
            )?);
        }
        let addresses = self.multicall(&calls, block).await?;
        calls.clear();
        let mut pool_addresses = Vec::new();
        for ((_, ticks), value) in pool_keys.iter().zip(addresses) {
            let pool = decode::<FactoryV3::getPoolCall>(&value)?;
            ensure!(
                pool != Address::ZERO,
                "{protocol} NFT refers to an unknown pool"
            );
            let pool = address(pool);
            calls.push(call(&pool, PoolV3::slot0Call {})?);
            calls.push(call(&pool, PoolV3::feeGrowthGlobal0X128Call {})?);
            calls.push(call(&pool, PoolV3::feeGrowthGlobal1X128Call {})?);
            for tick in ticks {
                calls.push(call(
                    &pool,
                    PoolV3::ticksCall {
                        tick: I24::try_from(*tick)?,
                    },
                )?);
            }
            pool_addresses.push(pool);
        }
        let states = self.multicall(&calls, block).await?;
        let mut cursor = 0;
        let mut pools = BTreeMap::new();
        for ((key, ticks), pool) in pool_keys.iter().zip(pool_addresses) {
            let slot = match dex {
                V3Protocol::Uniswap => {
                    let slot = decode::<PoolV3::slot0Call>(&states[cursor])?;
                    PoolSlot {
                        sqrt_price_x96: slot.sqrtPriceX96,
                        tick: slot.tick,
                    }
                }
                V3Protocol::PancakeSwap => {
                    let slot = decode::<PancakePoolV3::slot0Call>(&states[cursor])?;
                    PoolSlot {
                        sqrt_price_x96: slot.sqrtPriceX96,
                        tick: slot.tick,
                    }
                }
            };
            ensure!(
                (-887272..=887272).contains(&slot.tick.as_i32())
                    && slot.sqrt_price_x96 != U160::ZERO,
                "Invalid {protocol} pool price/tick"
            );
            let global = [
                decode::<PoolV3::feeGrowthGlobal0X128Call>(&states[cursor + 1])?,
                decode::<PoolV3::feeGrowthGlobal1X128Call>(&states[cursor + 2])?,
            ];
            cursor += 3;
            let mut boundaries = BTreeMap::new();
            for tick in ticks {
                boundaries.insert(*tick, decode::<PoolV3::ticksCall>(&states[cursor])?);
                cursor += 1;
            }
            pools.insert(
                *key,
                Pool {
                    address: pool,
                    slot,
                    global,
                    ticks: boundaries,
                },
            );
        }
        let mut output = ProtocolRead::default();
        output.receipts.insert(manager.into());
        for nft in nfts {
            let p = nft.position;
            let pool = pools
                .get(&(p.token0, p.token1, p.fee))
                .with_context(|| format!("Missing {protocol} pool snapshot"))?;
            let lower = p.tickLower.as_i32();
            let upper = p.tickUpper.as_i32();
            let lo = &pool.ticks[&lower];
            let hi = &pool.ticks[&upper];
            if p.liquidity > 0 {
                ensure!(
                    lo.initialized
                        && hi.initialized
                        && lo.liquidityGross > 0
                        && hi.liquidityGross > 0,
                    "Uninitialized Uniswap position boundaries"
                );
            }
            let principal = math::principal(
                p.liquidity,
                pool.slot.sqrt_price_x96.to::<U256>(),
                lower,
                upper,
            )?;
            let fee0 = math::fees(
                p.liquidity,
                pool.slot.tick.as_i32(),
                lower,
                upper,
                math::FeeGrowth {
                    global: pool.global[0],
                    outside_lower: lo.feeGrowthOutside0X128,
                    outside_upper: hi.feeGrowthOutside0X128,
                    last: p.feeGrowthInside0LastX128,
                    owed: p.tokensOwed0,
                },
            )?;
            let fee1 = math::fees(
                p.liquidity,
                pool.slot.tick.as_i32(),
                lower,
                upper,
                math::FeeGrowth {
                    global: pool.global[1],
                    outside_lower: lo.feeGrowthOutside1X128,
                    outside_upper: hi.feeGrowthOutside1X128,
                    last: p.feeGrowthInside1LastX128,
                    owed: p.tokensOwed1,
                },
            )?;
            let tokens = [address(p.token0), address(p.token1)];
            for token in &tokens {
                registry.recognize(
                    token,
                    &format!("{}…{}", &token[..8], &token[token.len() - 4..]),
                    false,
                );
            }
            let mut legs = Vec::new();
            for (index, fees) in [fee0, fee1].into_iter().enumerate() {
                if principal[index] != U256::ZERO {
                    legs.push(Leg {
                        mint: tokens[index].clone(),
                        amount: principal[index],
                        kind: "principal",
                    });
                }
                if fees != U256::ZERO {
                    legs.push(Leg {
                        mint: tokens[index].clone(),
                        amount: fees,
                        kind: "fees/owed",
                    });
                }
            }
            if legs.is_empty() {
                continue;
            }
            output.positions.push(ProtocolPosition {
                valuation_error: None,
                wallet: nft.wallet,
                protocol,
                id: format!("{manager}/{}", nft.id),
                name: format!(
                    "{}/{} #{}",
                    registry.tokens[&tokens[0]].symbol,
                    registry.tokens[&tokens[1]].symbol,
                    nft.id
                ),
                legs,
                accounts: vec![manager.into(), pool.address.clone(), tokens[0].clone(), tokens[1].clone()].into_iter().chain(if nft.farm { chef.map(String::from) } else { None }).collect(),
                details: format!(
                    "{protocol} NFT {} · pool {} · ticks {lower}…{upper} · liquidity {}\n\
                    Current principal plus uncollected fees and owed tokens. Owed tokens may include \
                    principal from decreased liquidity awaiting collection. Custody: {}. \
                    Farm incentive rewards and other third-party custody are excluded.",
                    nft.id, pool.address, p.liquidity, if nft.farm { "canonical MasterChef; beneficiary verified" } else { "direct wallet" }
                ),
                liquidation_ltv: None,
                ignored: false,
            });
        }
        Ok(output)
    }

    pub(super) async fn read_uniswap_v2(
        &self,
        block: &Block,
        registry: &mut Registry,
    ) -> Result<ProtocolRead> {
        let pairs: BTreeSet<_> = self
            .config
            .protocols
            .uniswap_v2_pairs
            .iter()
            .map(|pair| pair.to_ascii_lowercase())
            .collect();
        let mut calls = vec![call(V2_FACTORY, FactoryV2::feeToCall {})?];
        for pair in &pairs {
            calls.push(call(pair, PairV2::factoryCall {})?);
            calls.push(call(pair, PairV2::token0Call {})?);
            calls.push(call(pair, PairV2::token1Call {})?);
        }
        let roots = self.multicall(&calls, block).await?;
        let fee_on = decode::<FactoryV2::feeToCall>(&roots[0])? != Address::ZERO;
        calls.clear();
        let mut assets = Vec::new();
        for (pair, values) in pairs.iter().zip(roots[1..].chunks_exact(3)) {
            ensure!(
                address(decode::<PairV2::factoryCall>(&values[0])?) == V2_FACTORY,
                "Uniswap v2 factory mismatch"
            );
            let t0 = decode::<PairV2::token0Call>(&values[1])?;
            let t1 = decode::<PairV2::token1Call>(&values[2])?;
            ensure!(
                t0 != Address::ZERO && t0 < t1,
                "Invalid Uniswap v2 token pair"
            );
            calls.push(call(
                V2_FACTORY,
                FactoryV2::getPairCall {
                    token0: t0,
                    token1: t1,
                },
            )?);
            calls.push(call(pair, PairV2::totalSupplyCall {})?);
            calls.push(call(pair, PairV2::getReservesCall {})?);
            calls.push(call(pair, PairV2::kLastCall {})?);
            for token in [t0, t1] {
                calls.push(call(
                    &address(token),
                    ERC20::balanceOfCall {
                        wallet: Address::from_str(pair)?,
                    },
                )?);
            }
            for wallet in &self.config.wallets {
                calls.push(call(
                    pair,
                    ERC20::balanceOfCall {
                        wallet: Address::from_str(&wallet.address)?,
                    },
                )?);
            }
            assets.push([address(t0), address(t1)]);
        }
        let states = self.multicall(&calls, block).await?;
        let mut output = ProtocolRead::default();
        for ((pair, tokens), values) in pairs
            .iter()
            .zip(assets)
            .zip(states.chunks_exact(6 + self.config.wallets.len()))
        {
            ensure!(
                address(decode::<FactoryV2::getPairCall>(&values[0])?) == *pair,
                "Noncanonical Uniswap v2 pair"
            );
            output.receipts.insert(pair.clone());
            let supply = decode::<PairV2::totalSupplyCall>(&values[1])?;
            let reserves = decode::<PairV2::getReservesCall>(&values[2])?;
            let k_last = decode::<PairV2::kLastCall>(&values[3])?;
            let balances = [
                decode::<ERC20::balanceOfCall>(&values[4])?,
                decode::<ERC20::balanceOfCall>(&values[5])?,
            ];
            for token in &tokens {
                registry.recognize(
                    token,
                    &format!("{}…{}", &token[..8], &token[token.len() - 4..]),
                    false,
                );
            }
            for (wallet, held) in values[6..].iter().enumerate() {
                let held = decode::<ERC20::balanceOfCall>(held)?;
                if held == U256::ZERO {
                    continue;
                }
                let amounts = math::v2_amounts(
                    held,
                    supply,
                    balances,
                    [
                        reserves.reserve0.to::<U256>(),
                        reserves.reserve1.to::<U256>(),
                    ],
                    k_last,
                    fee_on,
                )?;
                output.positions.push(ProtocolPosition {
                    valuation_error: None,
                    wallet,
                    protocol: "Uniswap v2",
                    id: pair.clone(),
                    name: format!("{}/{} LP", registry.tokens[&tokens[0]].symbol, registry.tokens[&tokens[1]].symbol),
                    legs: (0..2)
                        .filter(|index| amounts[*index] != U256::ZERO)
                        .map(|index| Leg { mint: tokens[index].clone(), amount: amounts[index], kind: "principal" })
                        .collect(),
                    accounts: vec![pair.clone(), tokens[0].clone(), tokens[1].clone()],
                    details: format!(
                        "Uniswap v2 pair {pair} · raw LP shares {held}\n\
                        Share of actual pool balances, including retained trading fees, after pending \
                        protocol-fee dilution. Values precede token transfer taxes."
                    ),
                    liquidation_ltv: None,
                    ignored: self.filter.ignore.iter().any(|address| address.eq_ignore_ascii_case(pair)),
                });
            }
        }
        Ok(output)
    }
}
