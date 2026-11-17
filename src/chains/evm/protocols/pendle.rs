//! Pendle quantities and 30-minute TWAP asset equivalents, with separately
//! claimed interest/rewards. Stateful read simulations are isolated at B.
use super::{
    ProtocolPosition, ProtocolRead, address, call, decode, discovery::PendleMarket, math::mul_div,
};
use crate::chains::evm::{
    Evm,
    abi::{Call3, ERC20, NATIVE_CURRENCY},
    bootstrap::Registry,
    reconciliation::SessionDiscovery,
    rpc::Block,
};
use alloy_primitives::{Address, U256};
use alloy_sol_types::sol;
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

pub const ROUTER_STATIC: &str = "0x263833d47ea3fa4a30f269323aba6a107f9eb14c";
pub const ORACLE: &str = "0x5542be50420e88dd7d5b4a3d488fa6ed82f6dac2";
pub const FACTORIES: &[&str] = &[
    "0x27b1dacd74688af24a64bd3c9c1b143118740784",
    "0x1a6fcc85557bc4fb7b534ed835a03ef056552d52",
    "0x3d75bd20c983edb5fd218a1b7e0024f1056c7a2f",
    "0x6fcf753f2c67b83f7b09746bbc4fa0047b35d050",
    "0x6d247b1c044fa1e22e6b04fa9f71baf99eb29a9f",
];
const DURATION: u32 = 1800;
sol! {
    struct TokenAmount { address token; uint256 amount; }
    struct UserPYInfo { TokenAmount ptBalance; TokenAmount ytBalance; TokenAmount unclaimedInterest; TokenAmount[] unclaimedRewards; }
    struct UserMarketInfo { TokenAmount lpBalance; TokenAmount ptBalance; TokenAmount syBalance; TokenAmount[] unclaimedRewards; }
    struct UserSYInfo { TokenAmount syBalance; TokenAmount[] unclaimedRewards; }
    interface Market {
        function factory() external view returns(address);
        function readTokens() external view returns(address sy,address pt,address yt);
        function expiry() external view returns(uint256);
        function userReward(address token,address user) external view returns(uint128 index,uint128 accrued);
    }
    interface YieldToken { function userInterest(address user) external view returns(uint128 lastPYIndex,uint128 accruedInterest); }
    interface Factory { function isValidMarket(address market) external view returns(bool); }
    interface SY {
        function accruedRewards(address user) external view returns(uint256[]);
        function exchangeRate() external view returns(uint256);
        function assetInfo() external view returns(uint8 assetType,address assetAddress,uint8 assetDecimals);
    }
    interface Oracle {
        function getOracleState(address market,uint32 duration) external view returns(bool increaseCardinalityRequired,uint16 cardinalityRequired,bool oldestObservationSatisfied);
        function getPtToAssetRate(address market,uint32 duration) external view returns(uint256);
        function getYtToAssetRate(address market,uint32 duration) external view returns(uint256);
        function getLpToAssetRate(address market,uint32 duration) external view returns(uint256);
    }
    interface Static {
        function getUserPYInfo(address py,address user) external returns(UserPYInfo);
        function getUserMarketInfo(address market,address user) external returns(UserMarketInfo);
        function getUserSYInfo(address sy,address user) external returns(UserSYInfo);
    }
}
fn optional(mut call: Call3) -> Call3 {
    call.allowFailure = true;
    call
}

enum Probe {
    Balance(usize, String),
    Interest(usize, usize),
    Reward(usize, usize),
    YieldReward(usize, usize),
    SyReward(usize, usize),
}
struct Rate {
    asset: String,
    value: Option<U256>,
    reason: String,
}

impl Evm {
    pub(super) async fn read_pendle(
        &self,
        read: &mut ProtocolRead,
        markets: &[PendleMarket],
        inventory: &[BTreeSet<String>],
        registry: &mut Registry,
        block: &Block,
        discovery: &mut SessionDiscovery,
    ) -> Result<()> {
        let claim_cache = &mut discovery.pendle_claims;
        let mut candidates = inventory.to_vec();
        for (tokens, indexed) in candidates.iter_mut().zip(&discovery.pendle_indexed_tokens) {
            tokens.extend(indexed.iter().cloned());
        }
        if let Some(previous) = claim_cache.as_ref() {
            for (candidates, previous) in candidates.iter_mut().zip(previous) {
                candidates.extend(previous.iter().cloned());
            }
        }
        for position in &read.positions {
            for leg in &position.legs {
                candidates[position.wallet].insert(leg.mint.clone());
            }
        }
        let mut calls = Vec::new();
        let mut probes = Vec::new();
        let mut seen = BTreeSet::new();
        let mut sy_seen = BTreeSet::new();
        for (index, market) in markets.iter().enumerate() {
            for (wallet, owner) in self.config.wallets.iter().enumerate() {
                if ![&market.pt, &market.yt, &market.sy, &market.market]
                    .iter()
                    .any(|mint| candidates[wallet].contains(*mint))
                {
                    continue;
                }
                let user = Address::from_str(&owner.address)?;
                for token in [&market.pt, &market.yt, &market.sy, &market.market] {
                    if candidates[wallet].contains(token) && seen.insert((wallet, token.clone())) {
                        calls.push(call(token, ERC20::balanceOfCall { wallet: user })?);
                        probes.push(Probe::Balance(wallet, token.clone()));
                    }
                }
                // These stored accruals discover residual claims after the user
                // transfers or redeems all of their receipt tokens.
                calls.push(call(&market.yt, YieldToken::userInterestCall { user })?);
                probes.push(Probe::Interest(wallet, index));
                for token in &market.rewards {
                    calls.push(call(
                        &market.market,
                        Market::userRewardCall {
                            token: Address::from_str(token)?,
                            user,
                        },
                    )?);
                    probes.push(Probe::Reward(wallet, index));
                    calls.push(call(
                        &market.yt,
                        Market::userRewardCall {
                            token: Address::from_str(token)?,
                            user,
                        },
                    )?);
                    probes.push(Probe::YieldReward(wallet, index));
                }
                if sy_seen.insert((wallet, market.sy.clone())) {
                    calls.push(call(&market.sy, SY::accruedRewardsCall { user })?);
                    probes.push(Probe::SyReward(wallet, index));
                }
            }
        }
        let mut held = BTreeMap::new();
        let mut interests = BTreeSet::new();
        let mut rewards = BTreeSet::new();
        let mut sy_rewards = BTreeSet::new();
        for (probe, result) in probes.into_iter().zip(self.multicall(&calls, block).await?) {
            match probe {
                Probe::Balance(wallet, mint) => {
                    let amount = decode::<ERC20::balanceOfCall>(&result)?;
                    if amount == U256::ZERO
                        && let Some(receipts) = discovery.receipts.as_mut()
                    {
                        receipts.forget_empty(wallet, &mint);
                    }
                    held.insert((wallet, mint), amount);
                }
                Probe::Interest(wallet, index) => {
                    if decode::<YieldToken::userInterestCall>(&result)?.accruedInterest != 0 {
                        interests.insert((wallet, index));
                    }
                }
                Probe::Reward(wallet, index) => {
                    if decode::<Market::userRewardCall>(&result)?.accrued != 0 {
                        rewards.insert((wallet, index));
                    }
                }
                Probe::YieldReward(wallet, index) => {
                    if decode::<Market::userRewardCall>(&result)?.accrued != 0 {
                        interests.insert((wallet, index));
                    }
                }
                Probe::SyReward(wallet, index) => {
                    let values = decode::<SY::accruedRewardsCall>(&result)?;
                    ensure!(values.len() <= 64, "Pendle SY reward array exceeds bound");
                    if values.into_iter().any(|v| v != U256::ZERO) {
                        sy_rewards.insert((wallet, markets[index].sy.clone()));
                    }
                }
            }
        }
        let active: Vec<_> = markets
            .iter()
            .enumerate()
            .filter(|(index, market)| {
                self.config.wallets.iter().enumerate().any(|(wallet, _)| {
                    interests.contains(&(wallet, *index))
                        || rewards.contains(&(wallet, *index))
                        || sy_rewards.contains(&(wallet, market.sy.clone()))
                        || [&market.pt, &market.yt, &market.sy, &market.market]
                            .iter()
                            .any(|mint| {
                                held.get(&(wallet, (*mint).clone()))
                                    .is_some_and(|v| *v != U256::ZERO)
                                    || read
                                        .positions
                                        .iter()
                                        .filter(|p| p.wallet == wallet)
                                        .flat_map(|p| &p.legs)
                                        .any(|l| &l.mint == *mint)
                            })
                })
            })
            .collect();
        calls.clear();
        for (_, market) in &active {
            calls.push(call(&market.market, Market::factoryCall {})?);
            calls.push(call(&market.market, Market::readTokensCall {})?);
            calls.push(call(&market.market, Market::expiryCall {})?);
        }
        let identity = self.multicall(&calls, block).await?;
        let mut expiries = BTreeMap::new();
        calls.clear();
        for ((_, market), values) in active.iter().zip(identity.chunks_exact(3)) {
            let factory = address(decode::<Market::factoryCall>(&values[0])?);
            ensure!(
                FACTORIES.contains(&factory.as_str()),
                "Unknown Pendle market factory"
            );
            let tokens = decode::<Market::readTokensCall>(&values[1])?;
            ensure!(
                address(tokens.pt) == market.pt
                    && address(tokens.yt) == market.yt
                    && address(tokens.sy) == market.sy,
                "Pendle directory tokens disagree with the on-chain market"
            );
            expiries.insert(&market.market, decode::<Market::expiryCall>(&values[2])?);
            calls.push(call(
                &factory,
                Factory::isValidMarketCall {
                    market: Address::from_str(&market.market)?,
                },
            )?);
            calls.push(call(&market.sy, SY::assetInfoCall {})?);
            calls.push(call(&market.sy, SY::exchangeRateCall {})?);
            let target = Address::from_str(&market.market)?;
            calls.push(optional(call(
                ORACLE,
                Oracle::getOracleStateCall {
                    market: target,
                    duration: DURATION,
                },
            )?));
            calls.push(optional(call(
                ORACLE,
                Oracle::getPtToAssetRateCall {
                    market: target,
                    duration: DURATION,
                },
            )?));
            calls.push(optional(call(
                ORACLE,
                Oracle::getYtToAssetRateCall {
                    market: target,
                    duration: DURATION,
                },
            )?));
            calls.push(optional(call(
                ORACLE,
                Oracle::getLpToAssetRateCall {
                    market: target,
                    duration: DURATION,
                },
            )?));
        }
        let states = self.multicall(&calls, block).await?;
        let mut rates = BTreeMap::new();
        for ((_, market), values) in active.iter().zip(states.chunks_exact(7)) {
            ensure!(
                decode::<Factory::isValidMarketCall>(&values[0])?,
                "Invalid Pendle market"
            );
            let asset = decode::<SY::assetInfoCall>(&values[1])?;
            let mint = if asset.assetAddress == Address::ZERO {
                NATIVE_CURRENCY.into()
            } else {
                address(asset.assetAddress)
            };
            let exchange = decode::<SY::exchangeRateCall>(&values[2])?;
            ensure!(
                exchange != U256::ZERO && asset.assetDecimals <= 28,
                "Invalid Pendle SY asset/rate"
            );
            if mint != NATIVE_CURRENCY {
                registry.recognize(&mint, "Pendle accounting asset", false);
            }
            let ready = expiries[&market.market] <= U256::from(block.timestamp)
                || (values[3].success && {
                    let state = decode::<Oracle::getOracleStateCall>(&values[3])?;
                    !state.increaseCardinalityRequired && state.oldestObservationSatisfied
                });
            rates.insert(
                market.sy.clone(),
                Rate {
                    asset: mint.clone(),
                    value: Some(exchange),
                    reason: "same-block SY exchange rate".into(),
                },
            );
            for (token, index) in [(&market.pt, 4), (&market.yt, 5), (&market.market, 6)] {
                let quote = if ready && values[index].success {
                    Some(decode::<Oracle::getPtToAssetRateCall>(&values[index])?)
                } else {
                    None
                };
                let rate = Rate {
                    asset: mint.clone(),
                    value: quote,
                    reason: "30-minute Pendle TWAP is not available at this block".into(),
                };
                if rates
                    .get(token)
                    .is_none_or(|old: &Rate| old.value.is_none())
                {
                    rates.insert(token.clone(), rate);
                }
            }
        }
        let mut positions = Vec::new();
        let mut wallet_tokens = BTreeSet::new();
        let mut py_claimed = BTreeSet::new();
        let mut sy_claimed = BTreeSet::new();
        let mut next_cache = vec![BTreeSet::new(); self.config.wallets.len()];
        for (index, market) in active {
            for (wallet, owner) in self.config.wallets.iter().enumerate() {
                let relevant = interests.contains(&(wallet, index))
                    || rewards.contains(&(wallet, index))
                    || sy_rewards.contains(&(wallet, market.sy.clone()))
                    || [&market.pt, &market.yt, &market.market, &market.sy]
                        .iter()
                        .any(|mint| {
                            held.get(&(wallet, (*mint).clone()))
                                .is_some_and(|amount| *amount != U256::ZERO)
                                || read
                                    .positions
                                    .iter()
                                    .filter(|p| p.wallet == wallet)
                                    .flat_map(|p| &p.legs)
                                    .any(|leg| &leg.mint == *mint)
                        });
                if !relevant {
                    continue;
                }
                next_cache[wallet].extend([
                    market.pt.clone(),
                    market.yt.clone(),
                    market.market.clone(),
                    market.sy.clone(),
                ]);
                let user = Address::from_str(&owner.address)?;
                let amount = |mint: &str| {
                    held.get(&(wallet, mint.to_owned()))
                        .copied()
                        .unwrap_or_default()
                };
                for (mint, kind) in [
                    (&market.pt, "PT"),
                    (&market.yt, "YT"),
                    (&market.market, "LP"),
                    (&market.sy, "SY"),
                ] {
                    let balance = amount(mint);
                    read.receipts.insert(mint.clone());
                    if balance == U256::ZERO || !wallet_tokens.insert((wallet, mint.clone())) {
                        continue;
                    }
                    let mut position = ProtocolPosition::new(
                        wallet,
                        "Pendle",
                        mint,
                        format!("{} · {kind}", market.name),
                    );
                    position.add(mint, balance, "principal");
                    position.accounts = vec![mint.clone(), market.market.clone(), ORACLE.into()];
                    position.ignored = self.filter.ignore.contains(mint);
                    position.details = format!(
                        "Pendle {kind} · exact raw balance {balance} · expiry {} · principal uses same-block SY conversion or a 30-minute asset-equivalent TWAP, not an assumption of redemption at par. Points without a transferable claim are excluded.",
                        expiries[&market.market]
                    );
                    positions.push(position);
                }
                let py_owned = amount(&market.pt) != U256::ZERO
                    || amount(&market.yt) != U256::ZERO
                    || interests.contains(&(wallet, index));
                if py_owned && py_claimed.insert((wallet, market.yt.clone())) {
                    let values = self
                        .multicall(
                            &[call(
                                ROUTER_STATIC,
                                Static::getUserPYInfoCall {
                                    py: Address::from_str(&market.yt)?,
                                    user,
                                },
                            )?],
                            block,
                        )
                        .await?;
                    let claim = decode::<Static::getUserPYInfoCall>(&values[0])?;
                    ensure!(
                        address(claim.ptBalance.token) == market.pt
                            && address(claim.ytBalance.token) == market.yt
                            && address(claim.unclaimedInterest.token) == market.sy,
                        "Pendle PY lens identity mismatch"
                    );
                    let mut position = ProtocolPosition::new(
                        wallet,
                        "Pendle",
                        format!("{}/yield", market.yt),
                        format!("{} · accrued yield", market.name),
                    );
                    position.add(&market.sy, claim.unclaimedInterest.amount, "interest");
                    add_rewards(&mut position, claim.unclaimedRewards);
                    if !position.legs.is_empty() {
                        positions.push(position);
                    }
                }
                if amount(&market.market) != U256::ZERO || rewards.contains(&(wallet, index)) {
                    let values = self
                        .multicall(
                            &[call(
                                ROUTER_STATIC,
                                Static::getUserMarketInfoCall {
                                    market: Address::from_str(&market.market)?,
                                    user,
                                },
                            )?],
                            block,
                        )
                        .await?;
                    let claim = decode::<Static::getUserMarketInfoCall>(&values[0])?;
                    let mut position = ProtocolPosition::new(
                        wallet,
                        "Pendle",
                        format!("{}/rewards", market.market),
                        format!("{} · LP rewards", market.name),
                    );
                    add_rewards(&mut position, claim.unclaimedRewards);
                    if !position.legs.is_empty() {
                        positions.push(position);
                    }
                }
                if (amount(&market.sy) != U256::ZERO
                    || sy_rewards.contains(&(wallet, market.sy.clone())))
                    && sy_claimed.insert((wallet, market.sy.clone()))
                {
                    let values = self
                        .multicall(
                            &[call(
                                ROUTER_STATIC,
                                Static::getUserSYInfoCall {
                                    sy: Address::from_str(&market.sy)?,
                                    user,
                                },
                            )?],
                            block,
                        )
                        .await?;
                    let claim = decode::<Static::getUserSYInfoCall>(&values[0])?;
                    let mut position = ProtocolPosition::new(
                        wallet,
                        "Pendle",
                        format!("{}/rewards", market.sy),
                        format!("{} · SY rewards", market.name),
                    );
                    add_rewards(&mut position, claim.unclaimedRewards);
                    if !position.legs.is_empty() {
                        positions.push(position);
                    }
                }
            }
        }
        read.positions.extend(positions);
        for position in &mut read.positions {
            for leg in &mut position.legs {
                if let Some(rate) = rates.get(&leg.mint) {
                    if let Some(value) = rate.value {
                        let raw = leg.amount;
                        let original = leg.mint.clone();
                        leg.amount = mul_div(
                            raw,
                            value,
                            U256::from(1_000_000_000_000_000_000_u64),
                            leg.kind == "debt",
                        )?;
                        leg.mint = rate.asset.clone();
                        position.details.push_str(&format!("\nPendle {original}: {raw} raw units → {} raw accounting-asset units at block {}",leg.amount,block.number));
                    } else {
                        position.valuation_error = Some(rate.reason.clone());
                    }
                }
            }
            position.legs.retain(|leg| leg.amount != U256::ZERO);
        }
        *claim_cache = Some(next_cache);
        discovery.pendle_indexed_tokens.clear();
        Ok(())
    }
}

fn add_rewards(position: &mut ProtocolPosition, rewards: Vec<TokenAmount>) {
    for reward in rewards {
        position.add(address(reward.token), reward.amount, "reward");
    }
    position.details.push_str("\nAccrued rewards/interest are simulated with the canonical RouterStatic in an isolated eth_call at the snapshot block. No transaction is submitted. Simulated transfers never enter wallet balances.");
}
