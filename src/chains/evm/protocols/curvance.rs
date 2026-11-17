//! Curvance market identities come from its canonical CentralRegistry. Posted
//! collateral is a subset of wallet shares. Pending interest is simulated at B
//! inside an indivisible nested Multicall, never sent as a transaction.
use super::{ProtocolPosition, ProtocolRead, address, call, decode, vaults::VaultSpec};
use crate::chains::{
    evm::{
        Evm,
        abi::{ERC20, MULTICALL, Multicall3},
        bootstrap::Registry,
        rpc::Block,
    },
    monad::deployments,
};
use alloy_primitives::{Address, U256};
use alloy_sol_types::sol;
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

sol! {
    struct AccountSnapshot {
        address asset;
        address underlying;
        uint8 decimals;
        bool isCollateral;
        uint256 collateralPosted;
        uint256 debtBalance;
    }
    interface CentralRegistry {
        function marketManagers() external view returns (address[] memory);
    }
    interface MarketManager {
        function centralRegistry() external view returns (address);
        function queryTokensListed() external view returns (address[] memory);
        function assetsOf(address account) external view returns (address[] memory);
    }
    interface CToken {
        function centralRegistry() external view returns (address);
        function marketManager() external view returns (address);
        function asset() external view returns (address);
        function getSnapshot(address account) external view returns (AccountSnapshot memory);
        function getSnapshotUpdated(address account) external returns (AccountSnapshot memory);
        function convertToAssets(uint256 shares) external view returns (uint256);
    }
}

struct Market {
    address: String,
    tokens: Vec<String>,
    accounts: Vec<BTreeSet<String>>,
}
struct Holding {
    market: usize,
    wallet: usize,
    token: String,
    shares: U256,
}
struct Claim {
    holding: Holding,
    snapshot: AccountSnapshot,
}

impl Evm {
    pub(super) async fn read_curvance(
        &self,
        block: &Block,
        registry: &mut Registry,
    ) -> Result<ProtocolRead> {
        let markets = self.curvance_markets(block).await?;
        let mut output = ProtocolRead::default();
        let mut candidates = Vec::new();
        let mut calls = Vec::new();
        for (market, directory) in markets.iter().enumerate() {
            for token in &directory.tokens {
                output.receipts.insert(token.clone());
                for (wallet, owner) in self.config.wallets.iter().enumerate() {
                    candidates.push((market, wallet, token));
                    calls.push(call(
                        token,
                        ERC20::balanceOfCall {
                            wallet: Address::from_str(&owner.address)?,
                        },
                    )?);
                }
            }
        }
        let mut active = Vec::new();
        for ((market, wallet, token), result) in candidates
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            let shares = decode::<ERC20::balanceOfCall>(&result)?;
            // assetsOf includes collateral and debt even when no receipt shares
            // are held. A separate balance check also finds unpledged supplies.
            if shares != U256::ZERO || markets[market].accounts[wallet].contains(token) {
                active.push(Holding {
                    market,
                    wallet,
                    token: token.clone(),
                    shares,
                });
            }
        }
        ensure!(
            active.len()
                <= self
                    .config
                    .protocols
                    .max_positions_per_wallet
                    .saturating_mul(self.config.wallets.len()),
            "Curvance position inventory exceeds configured limit"
        );
        calls.clear();
        for holding in &active {
            calls.extend([
                call(&holding.token, CToken::centralRegistryCall {})?,
                call(&holding.token, CToken::marketManagerCall {})?,
                call(&holding.token, CToken::assetCall {})?,
                call(
                    &holding.token,
                    CToken::getSnapshotCall {
                        account: Address::from_str(&self.config.wallets[holding.wallet].address)?,
                    },
                )?,
            ]);
        }
        let identities = self.multicall(&calls, block).await?;
        let mut claims = Vec::new();
        for (holding, results) in active.into_iter().zip(identities.chunks_exact(4)) {
            ensure!(
                address(decode::<CToken::centralRegistryCall>(&results[0])?)
                    == deployments::CURVANCE_REGISTRY,
                "Curvance token registry mismatch"
            );
            ensure!(
                address(decode::<CToken::marketManagerCall>(&results[1])?)
                    == markets[holding.market].address,
                "Curvance token market mismatch"
            );
            let underlying = decode::<CToken::assetCall>(&results[2])?;
            let snapshot = decode::<CToken::getSnapshotCall>(&results[3])?;
            validate_snapshot(&holding, &snapshot, underlying)?;
            claims.push(Claim { holding, snapshot });
        }
        calls.clear();
        for claim in &claims {
            let h = &claim.holding;
            let account = Address::from_str(&self.config.wallets[h.wallet].address)?;
            // Keep the simulated accrual and exact conversions in ONE child
            // aggregate. The outer RPC batch size cannot split this dependency.
            calls.push(call(
                MULTICALL,
                Multicall3::aggregate3Call {
                    calls: vec![
                        call(&h.token, CToken::getSnapshotUpdatedCall { account })?,
                        call(&h.token, CToken::convertToAssetsCall { shares: h.shares })?,
                        call(
                            &h.token,
                            CToken::convertToAssetsCall {
                                shares: claim.snapshot.collateralPosted,
                            },
                        )?,
                        call(&h.token, ERC20::balanceOfCall { wallet: account })?,
                    ],
                },
            )?);
        }
        let states = self.multicall(&calls, block).await?;
        let mut positions = BTreeMap::new();
        for (claim, result) in claims.into_iter().zip(states) {
            let h = claim.holding;
            let values = decode::<Multicall3::aggregate3Call>(&result)?;
            ensure!(values.len() == 4, "Incomplete Curvance accrued state");
            let snapshot = decode::<CToken::getSnapshotUpdatedCall>(&values[0])?;
            validate_snapshot(&h, &snapshot, claim.snapshot.underlying)?;
            ensure!(
                snapshot.collateralPosted == claim.snapshot.collateralPosted
                    && snapshot.decimals == claim.snapshot.decimals,
                "Curvance accrual changed share identity"
            );
            ensure!(
                decode::<ERC20::balanceOfCall>(&values[3])? == h.shares,
                "Curvance accrual changed wallet shares"
            );
            let supplied = decode::<CToken::convertToAssetsCall>(&values[1])?;
            let collateral = decode::<CToken::convertToAssetsCall>(&values[2])?;
            ensure!(
                collateral <= supplied && (h.shares != U256::ZERO || supplied == U256::ZERO),
                "Invalid Curvance share conversion"
            );
            if supplied == U256::ZERO && snapshot.debtBalance == U256::ZERO {
                continue;
            }
            let mint = address(snapshot.underlying);
            registry.recognize(&mint, &format!("{}…{}", &mint[..8], &mint[38..]), true);
            let manager = &markets[h.market].address;
            let position = positions.entry((h.wallet, h.market)).or_insert_with(|| {
                let mut p = ProtocolPosition::new(h.wallet, "Curvance", manager, format!("Lending {}…{}", &manager[..8], &manager[38..]));
                p.accounts = vec![deployments::CURVANCE_REGISTRY.into(), manager.clone()];
                p.details = "Canonical Curvance market; wallet shares include posted collateral. Assets use exact share conversions after simulated interest accrual at the pinned block. Debt includes that accrual. No transactions are submitted. Rewards are excluded.".into();
                p
            });
            position.add(
                &mint,
                collateral,
                if snapshot.isCollateral {
                    "collateral"
                } else {
                    "deposit"
                },
            );
            position.add(&mint, supplied - collateral, "deposit");
            position.add(&mint, snapshot.debtBalance, "debt");
            position.accounts.extend([h.token.clone(), mint]);
            position.details.push_str(&format!(
                "\nReceipt {} · owned raw shares {} · posted shares {} · accrued debt raw {}",
                h.token, h.shares, snapshot.collateralPosted, snapshot.debtBalance
            ));
        }
        for position in positions.values_mut() {
            let symbols: BTreeSet<_> = position
                .legs
                .iter()
                .map(|leg| registry.tokens[&leg.mint].symbol.as_str())
                .collect();
            position.name = format!(
                "Lending {}",
                symbols.into_iter().collect::<Vec<_>>().join(" / ")
            );
        }
        output.positions = positions.into_values().collect();
        Ok(output)
    }

    async fn curvance_markets(&self, block: &Block) -> Result<Vec<Market>> {
        let root = self
            .multicall(
                &[call(
                    deployments::CURVANCE_REGISTRY,
                    CentralRegistry::marketManagersCall {},
                )?],
                block,
            )
            .await?;
        let managers = decode::<CentralRegistry::marketManagersCall>(&root[0])?;
        ensure!(
            managers.len() <= 256,
            "Curvance market directory is oversized"
        );
        let mut seen = BTreeSet::new();
        let mut calls = Vec::new();
        for manager in &managers {
            ensure!(
                *manager != Address::ZERO && seen.insert(*manager),
                "Invalid/duplicate Curvance market"
            );
            let manager = address(*manager);
            calls.extend([
                call(&manager, MarketManager::centralRegistryCall {})?,
                call(&manager, MarketManager::queryTokensListedCall {})?,
            ]);
            for wallet in &self.config.wallets {
                calls.push(call(
                    &manager,
                    MarketManager::assetsOfCall {
                        account: Address::from_str(&wallet.address)?,
                    },
                )?);
            }
        }
        let results = self.multicall(&calls, block).await?;
        let mut markets = Vec::new();
        let mut receipts = BTreeSet::new();
        for (manager, values) in managers
            .into_iter()
            .zip(results.chunks_exact(2 + self.config.wallets.len()))
        {
            ensure!(
                address(decode::<MarketManager::centralRegistryCall>(&values[0])?)
                    == deployments::CURVANCE_REGISTRY,
                "Curvance market registry mismatch"
            );
            let tokens = decode::<MarketManager::queryTokensListedCall>(&values[1])?;
            ensure!(tokens.len() <= 16, "Curvance token directory is oversized");
            for token in &tokens {
                ensure!(
                    *token != Address::ZERO && receipts.insert(*token),
                    "Invalid/duplicate Curvance receipt"
                );
            }
            let tokens = tokens.into_iter().map(address).collect::<Vec<_>>();
            let mut accounts = Vec::new();
            for result in &values[2..] {
                let active = decode::<MarketManager::assetsOfCall>(result)?;
                ensure!(
                    active.len() <= tokens.len(),
                    "Oversized Curvance account inventory"
                );
                let mut selected = BTreeSet::new();
                for token in active {
                    let token = address(token);
                    ensure!(
                        tokens.contains(&token) && selected.insert(token),
                        "Curvance account references unknown/duplicate token"
                    );
                }
                accounts.push(selected);
            }
            markets.push(Market {
                address: address(manager),
                tokens,
                accounts,
            });
        }
        Ok(markets)
    }

    pub(super) async fn curvance_optimizer_vaults(&self, block: &Block) -> Result<Vec<VaultSpec>> {
        // Official Curvance SDK mainnet deployment: High Yield AUSD (hyAUSD).
        let optimizer = deployments::CURVANCE_AUSD_OPTIMIZER;
        let identity = self
            .multicall(&[call(optimizer, CToken::centralRegistryCall {})?], block)
            .await?;
        ensure!(
            address(decode::<CToken::centralRegistryCall>(&identity[0])?)
                == deployments::CURVANCE_REGISTRY,
            "Curvance optimizer registry mismatch"
        );
        Ok(vec![VaultSpec::new(
            optimizer,
            "Curvance",
            "High Yield AUSD",
        )])
    }
}

fn validate_snapshot(
    holding: &Holding,
    snapshot: &AccountSnapshot,
    underlying: Address,
) -> Result<()> {
    ensure!(
        address(snapshot.asset) == holding.token
            && snapshot.underlying == underlying
            && underlying != Address::ZERO
            && snapshot.asset != underlying,
        "Curvance snapshot identity mismatch"
    );
    ensure!(
        snapshot.collateralPosted <= holding.shares,
        "Curvance posted collateral exceeds owned shares"
    );
    Ok(())
}
