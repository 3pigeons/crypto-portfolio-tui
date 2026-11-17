//! Venus Core + isolated lending pools. Direct vToken shares include collateral;
//! pending interest and VAI liabilities are simulated in hash-pinned eth_call.
use super::{ProtocolPosition, ProtocolRead, address, call, decode, math::mul_div};
use crate::chains::{
    bsc::deployments,
    evm::{
        Evm,
        abi::{ERC20, MULTICALL, Multicall3, NATIVE_CURRENCY},
        bootstrap::Registry,
        rpc::Block,
    },
};
use alloy_primitives::{Address, U256};
use alloy_sol_types::sol;
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

sol! {
    struct VenusPool {
        string name;
        address creator;
        address comptroller;
        uint256 blockPosted;
        uint256 timestampPosted;
    }
    interface PoolRegistry { function getAllPools() external view returns (VenusPool[] memory); }
    interface Comptroller {
        function isComptroller() external view returns (bool);
        function getAllMarkets() external view returns (address[] memory);
        function getAssetsIn(address account) external view returns (address[] memory);
        function poolRegistry() external view returns (address);
        function mintedVAIs(address account) external view returns (uint256);
        function vaiController() external view returns (address);
        // Core's third word is a boolean incentive flag; isolated pools return
        // a liquidation threshold. Its value is not used for reference LTV.
        function markets(address vToken) external view returns (bool listed, uint256 collateralFactor, uint256 thirdWord);
    }
    interface VToken {
        function comptroller() external view returns (address);
        function underlying() external view returns (address);
        function accrueInterest() external returns (uint256);
        function getAccountSnapshot(address account) external view returns (uint256 error, uint256 shares, uint256 debt, uint256 exchangeRate);
    }
    interface VaiController {
        function comptroller() external view returns (address);
        function accrueVAIInterest() external;
        function getVAIRepayAmount(address account) external view returns (uint256);
    }
}

struct Pool {
    controller: String,
    name: String,
    tokens: Vec<String>,
    entered: Vec<BTreeSet<String>>,
}
struct Holding {
    pool: usize,
    wallet: usize,
    token: String,
    shares: U256,
}

impl Evm {
    pub(super) async fn read_venus(
        &self,
        block: &Block,
        registry: &mut Registry,
    ) -> Result<ProtocolRead> {
        let mut roots = vec![
            call(
                deployments::VENUS_POOL_REGISTRY,
                PoolRegistry::getAllPoolsCall {},
            )?,
            call(deployments::VENUS_CORE, Comptroller::vaiControllerCall {})?,
            call(
                deployments::VENUS_VAI_CONTROLLER,
                VaiController::comptrollerCall {},
            )?,
        ];
        for wallet in &self.config.wallets {
            roots.push(call(
                deployments::VENUS_CORE,
                Comptroller::mintedVAIsCall {
                    account: Address::from_str(&wallet.address)?,
                },
            )?);
        }
        let roots = self.multicall(&roots, block).await?;
        ensure!(
            address(decode::<Comptroller::vaiControllerCall>(&roots[1])?)
                == deployments::VENUS_VAI_CONTROLLER
                && address(decode::<VaiController::comptrollerCall>(&roots[2])?)
                    == deployments::VENUS_CORE,
            "Venus VAI controller mismatch"
        );
        let directory = decode::<PoolRegistry::getAllPoolsCall>(&roots[0])?;
        ensure!(directory.len() <= 128, "Venus pool directory is oversized");
        let mut controllers = vec![(deployments::VENUS_CORE.to_string(), "Core".to_string())];
        let mut seen = BTreeSet::from([deployments::VENUS_CORE.to_string()]);
        for pool in directory {
            let controller = address(pool.comptroller);
            ensure!(
                pool.comptroller != Address::ZERO && seen.insert(controller.clone()),
                "Invalid/duplicate Venus controller"
            );
            let name = pool
                .name
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect();
            controllers.push((controller, name));
        }
        let mut calls = Vec::new();
        for (controller, _) in &controllers {
            calls.extend([
                call(controller, Comptroller::isComptrollerCall {})?,
                call(controller, Comptroller::getAllMarketsCall {})?,
            ]);
            if controller != deployments::VENUS_CORE {
                calls.push(call(controller, Comptroller::poolRegistryCall {})?);
            }
            for wallet in &self.config.wallets {
                calls.push(call(
                    controller,
                    Comptroller::getAssetsInCall {
                        account: Address::from_str(&wallet.address)?,
                    },
                )?);
            }
        }
        let states = self.multicall(&calls, block).await?;
        let mut states = states.iter();
        let mut pools = Vec::new();
        let mut all_tokens = BTreeSet::new();
        let mut output = ProtocolRead::default();
        for (controller, name) in controllers {
            ensure!(
                decode::<Comptroller::isComptrollerCall>(states.next().expect("complete batch"))?,
                "Venus controller identity mismatch"
            );
            let tokens =
                decode::<Comptroller::getAllMarketsCall>(states.next().expect("complete batch"))?;
            ensure!(tokens.len() <= 256, "Venus market directory is oversized");
            if controller != deployments::VENUS_CORE {
                ensure!(
                    address(decode::<Comptroller::poolRegistryCall>(
                        states.next().expect("complete batch")
                    )?) == deployments::VENUS_POOL_REGISTRY,
                    "Venus pool registry mismatch"
                );
            }
            let mut receipts = BTreeSet::new();
            for token in tokens {
                ensure!(
                    token != Address::ZERO
                        && receipts.insert(address(token))
                        && all_tokens.insert(address(token)),
                    "Invalid/duplicate Venus receipt"
                );
            }
            let mut entered = Vec::new();
            for _ in &self.config.wallets {
                let assets =
                    decode::<Comptroller::getAssetsInCall>(states.next().expect("complete batch"))?;
                ensure!(
                    assets.len() <= receipts.len(),
                    "Oversized Venus account inventory"
                );
                let mut selected = BTreeSet::new();
                for token in assets {
                    let token = address(token);
                    ensure!(
                        receipts.contains(&token) && selected.insert(token),
                        "Venus account references unknown/duplicate market"
                    );
                }
                entered.push(selected);
            }
            output.receipts.extend(receipts.iter().cloned());
            pools.push(Pool {
                controller,
                name,
                tokens: receipts.into_iter().collect(),
                entered,
            });
        }
        let mut candidates = Vec::new();
        calls.clear();
        for (pool, p) in pools.iter().enumerate() {
            for token in &p.tokens {
                for (wallet, owner) in self.config.wallets.iter().enumerate() {
                    calls.push(call(
                        token,
                        ERC20::balanceOfCall {
                            wallet: Address::from_str(&owner.address)?,
                        },
                    )?);
                    candidates.push((pool, wallet, token));
                }
            }
        }
        let mut active = Vec::new();
        let mut per_wallet = vec![0; self.config.wallets.len()];
        for ((pool, wallet, token), state) in candidates
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            let shares = decode::<ERC20::balanceOfCall>(&state)?;
            if shares != U256::ZERO || pools[pool].entered[wallet].contains(token) {
                per_wallet[wallet] += 1;
                ensure!(
                    per_wallet[wallet] <= self.config.protocols.max_positions_per_wallet,
                    "Venus inventory exceeds configured limit"
                );
                active.push(Holding {
                    pool,
                    wallet,
                    token: token.clone(),
                    shares,
                });
            }
        }
        calls.clear();
        for h in &active {
            calls.extend([
                call(&h.token, VToken::comptrollerCall {})?,
                call(
                    &pools[h.pool].controller,
                    Comptroller::marketsCall {
                        vToken: Address::from_str(&h.token)?,
                    },
                )?,
            ]);
            if h.token != deployments::VENUS_VBNB {
                calls.push(call(&h.token, VToken::underlyingCall {})?);
            }
        }
        let identities = self.multicall(&calls, block).await?;
        let mut identities = identities.iter();
        let mut claims = Vec::new();
        for h in active {
            ensure!(
                address(decode::<VToken::comptrollerCall>(
                    identities.next().expect("complete batch")
                )?) == pools[h.pool].controller,
                "Venus receipt comptroller mismatch"
            );
            let status =
                decode::<Comptroller::marketsCall>(identities.next().expect("complete batch"))?;
            ensure!(
                status.listed && status.collateralFactor <= U256::from(10).pow(U256::from(18)),
                "Invalid Venus market configuration"
            );
            let mint = if h.token == deployments::VENUS_VBNB {
                NATIVE_CURRENCY.into()
            } else {
                let mint =
                    decode::<VToken::underlyingCall>(identities.next().expect("complete batch"))?;
                ensure!(
                    mint != Address::ZERO && address(mint) != h.token,
                    "Invalid Venus underlying"
                );
                address(mint)
            };
            let collateral = pools[h.pool].entered[h.wallet].contains(&h.token)
                && status.collateralFactor > U256::ZERO;
            claims.push((h, mint, collateral));
        }
        calls.clear();
        for (h, _, _) in &claims {
            calls.push(call(
                MULTICALL,
                Multicall3::aggregate3Call {
                    calls: vec![
                        call(&h.token, VToken::accrueInterestCall {})?,
                        call(
                            &h.token,
                            VToken::getAccountSnapshotCall {
                                account: Address::from_str(&self.config.wallets[h.wallet].address)?,
                            },
                        )?,
                    ],
                },
            )?);
        }
        let mut positions = BTreeMap::new();
        for ((h, mint, collateral), result) in
            claims.into_iter().zip(self.multicall(&calls, block).await?)
        {
            let values = decode::<Multicall3::aggregate3Call>(&result)?;
            ensure!(
                values.len() == 2
                    && decode::<VToken::accrueInterestCall>(&values[0])? == U256::ZERO,
                "Venus interest accrual failed"
            );
            let state = decode::<VToken::getAccountSnapshotCall>(&values[1])?;
            ensure!(
                state.error == U256::ZERO
                    && state.shares == h.shares
                    && state.exchangeRate > U256::ZERO,
                "Invalid Venus accrued snapshot"
            );
            let supplied = mul_div(
                state.shares,
                state.exchangeRate,
                U256::from(10).pow(U256::from(18)),
                false,
            )?;
            if supplied == U256::ZERO && state.debt == U256::ZERO {
                continue;
            }
            if mint != NATIVE_CURRENCY {
                registry.recognize(&mint, &format!("{}…{}", &mint[..8], &mint[38..]), true);
            }
            let p = &pools[h.pool];
            let position = positions.entry((h.wallet, h.pool)).or_insert_with(|| {
                let mut pos = ProtocolPosition::new(h.wallet, "Venus", &p.controller, format!("{} lending", p.name));
                pos.accounts = vec![p.controller.clone()];
                pos.details = "Venus direct supplies, collateral and debt at the pinned block, with pending interest simulated before the account snapshot. Entered markets with nonzero collateral factors contribute collateral; all receipt shares count once. Incentive rewards are excluded.".into();
                pos
            });
            position.add(
                &mint,
                supplied,
                if collateral { "collateral" } else { "deposit" },
            );
            position.add(&mint, state.debt, "debt");
            position.accounts.push(h.token);
        }
        output.positions.extend(positions.into_values());
        calls.clear();
        let mut borrowers = Vec::new();
        for (wallet, result) in roots.iter().skip(3).enumerate() {
            if decode::<Comptroller::mintedVAIsCall>(result)? != U256::ZERO {
                calls.push(call(
                    MULTICALL,
                    Multicall3::aggregate3Call {
                        calls: vec![
                            call(
                                deployments::VENUS_VAI_CONTROLLER,
                                VaiController::accrueVAIInterestCall {},
                            )?,
                            call(
                                deployments::VENUS_VAI_CONTROLLER,
                                VaiController::getVAIRepayAmountCall {
                                    account: Address::from_str(
                                        &self.config.wallets[wallet].address,
                                    )?,
                                },
                            )?,
                        ],
                    },
                )?);
                borrowers.push(wallet);
            }
        }
        for (wallet, result) in borrowers
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            let values = decode::<Multicall3::aggregate3Call>(&result)?;
            ensure!(values.len() == 2, "Missing Venus VAI debt");
            decode::<VaiController::accrueVAIInterestCall>(&values[0])?;
            let debt = decode::<VaiController::getVAIRepayAmountCall>(&values[1])?;
            ensure!(
                debt > U256::ZERO,
                "Venus VAI liability disappeared during accrual"
            );
            registry.recognize(deployments::VAI, "VAI", true);
            let mut position = ProtocolPosition::new(
                wallet,
                "Venus",
                deployments::VENUS_VAI_CONTROLLER,
                "VAI borrowing",
            );
            position.add(deployments::VAI, debt, "debt");
            position.accounts = vec![
                deployments::VENUS_CORE.into(),
                deployments::VENUS_VAI_CONTROLLER.into(),
            ];
            position.details = "VAI repay obligation including interest at the pinned block. A missing VAI quote leaves this liability unpriced.".into();
            output.positions.push(position);
        }
        Ok(output)
    }
}
