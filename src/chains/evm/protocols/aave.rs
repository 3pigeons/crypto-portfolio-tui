//! Aave's canonical data providers return interest-accrued aToken balances and
//! stable/variable liabilities at the pinned block. No cached USD totals are used.
use super::{Leg, ProtocolPosition, ProtocolRead, address, call, decode};
use crate::chains::evm::{
    Evm, abi, bootstrap::Registry, reconciliation::SessionDiscovery, rpc::Block,
};
use alloy_primitives::{Address, U256};
use alloy_sol_types::sol;
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

sol! {
    struct ReserveToken { string symbol; address tokenAddress; }
    interface DataProvider {
        function getAllATokens() external view returns (ReserveToken[] memory);
        function ADDRESSES_PROVIDER() external view returns (address);
        function getAllReservesTokens() external view returns (ReserveToken[] memory);
        function getReserveTokensAddresses(address asset) external view returns (address aTokenAddress, address stableDebtTokenAddress, address variableDebtTokenAddress);
        function getUserReserveData(address asset, address user) external view returns (
            uint256 currentATokenBalance, uint256 currentStableDebt, uint256 currentVariableDebt,
            uint256 principalStableDebt, uint256 scaledVariableDebt, uint256 stableBorrowRate,
            uint256 liquidityRate, uint40 stableRateLastUpdated, bool usageAsCollateralEnabled
        );
    }
    interface LendingPool {
        function getUserConfiguration(address user) external view returns(uint256 data);
        function getReserveAddressById(uint16 id) external view returns(address);
        function getUserAccountData(address user) external view returns (
            uint256 totalCollateralBase, uint256 totalDebtBase, uint256 availableBorrowsBase,
            uint256 currentLiquidationThreshold, uint256 ltv, uint256 healthFactor
        );
    }
}

pub struct Market {
    pub id: &'static str,
    pub label: &'static str,
    pub provider: &'static str,
    pub addresses_provider: &'static str,
    pub pool: &'static str,
}

// Published aave-dao/aave-address-book Ethereum deployments, checked 2026-10-28.
pub const MARKETS: &[Market] = &[
    Market {
        id: "v3-core",
        label: "V3 Core",
        provider: "0x0a16f2fcc0d44fae41cc54e079281d84a363becd",
        addresses_provider: "0x2f39d218133afab8f2b819b1066c7e434ad94e9e",
        pool: "0x87870bca3f3fd6335c3f4ce8392d69350b4fa4e2",
    },
    Market {
        id: "v3-lido",
        label: "V3 Lido",
        provider: "0xb85b2bfebec4f5f401dbf92ac147a3076391fcd5",
        addresses_provider: "0xcfbf336fe147d643b9cb705648500e101504b16d",
        pool: "0x4e033931ad43597d96d6bcc25c280717730b58b1",
    },
    Market {
        id: "v3-etherfi",
        label: "V3 EtherFi",
        provider: "0x7c8509591f9693d21280d96e149a08a3bf69cd0c",
        addresses_provider: "0xeba440b438ad808101d1c451c1c5322c90befcda",
        pool: "0x0aa97c284e98396202b6a04024f5e2c65026f3c0",
    },
    Market {
        id: "v2-core",
        label: "V2 Core",
        provider: "0x057835ad21a177dbdd3090bb1cae03eacf78fc6d",
        addresses_provider: "0xb53c1a33016b2dc2ff3653530bff1848a515c8c5",
        pool: "0x7d2768de32b0b80b7a3454c06bdac94a69ddc7a9",
    },
    Market {
        id: "spark",
        label: "SparkLend",
        provider: "0xfc21d6d146e6086b8359705c8b28512a983db0cb",
        addresses_provider: "0x02c3ea4e34c0cbd694d2adfa2c690eecbc1793ee",
        pool: "0xc13e21b648a5ee794902342038ff3adab66be987",
    },
];

enum Query {
    Receipts {
        market: usize,
        asset: String,
    },
    Balance {
        market: usize,
        wallet: usize,
        asset: String,
    },
    Risk {
        market: usize,
        wallet: usize,
    },
}

impl Evm {
    pub(super) async fn read_aave(
        &self,
        block: &Block,
        registry: &mut Registry,
        discovery: &SessionDiscovery,
    ) -> Result<ProtocolRead> {
        let markets: Vec<_> = self
            .network
            .aave_markets()
            .iter()
            .chain(self.network.neverland_markets())
            .filter(|market| {
                (market.id.starts_with("neverland-") && self.config.protocols.neverland)
                    || (market.id == "spark" && self.config.protocols.spark)
                    || (self.config.protocols.aave
                        && self
                            .config
                            .protocols
                            .aave_markets
                            .iter()
                            .any(|id| id == market.id))
            })
            .collect();
        let mut calls = Vec::new();
        for market in &markets {
            calls.push(call(
                market.provider,
                DataProvider::ADDRESSES_PROVIDERCall {},
            )?);
            calls.push(call(
                market.provider,
                DataProvider::getAllReservesTokensCall {},
            )?);
            calls.push(call(market.provider, DataProvider::getAllATokensCall {})?);
            for wallet in &self.config.wallets {
                let user = Address::from_str(&wallet.address)?;
                calls.push(call(
                    market.pool,
                    LendingPool::getUserConfigurationCall { user },
                )?);
                calls.push(call(
                    market.pool,
                    LendingPool::getUserAccountDataCall { user },
                )?);
            }
        }
        let roots = self.multicall(&calls, block).await?;
        let mut output = ProtocolRead::default();
        let mut reserves_by_market = Vec::new();
        let mut selected =
            vec![vec![BTreeSet::<String>::new(); self.config.wallets.len()]; markets.len()];
        let mut indexed_reserves = BTreeMap::<(usize, u16), Vec<usize>>::new();
        let mut risk_results = Vec::new();
        let mut receipt_identities = BTreeMap::new();
        let mut offset = 0;
        for (market_index, market) in markets.iter().enumerate() {
            ensure!(
                address(decode::<DataProvider::ADDRESSES_PROVIDERCall>(
                    &roots[offset]
                )?) == market.addresses_provider,
                "Aave addresses provider mismatch"
            );
            let reserves = decode::<DataProvider::getAllReservesTokensCall>(&roots[offset + 1])?;
            let a_tokens = decode::<DataProvider::getAllATokensCall>(&roots[offset + 2])?;
            ensure!(
                reserves.len() <= 128 && a_tokens.len() == reserves.len(),
                "Invalid Aave reserve/receipt directory"
            );
            let mut seen = BTreeSet::new();
            let mut receipts = BTreeSet::new();
            for (reserve, receipt) in reserves.iter().zip(&a_tokens) {
                let asset = address(reserve.tokenAddress);
                let receipt = address(receipt.tokenAddress);
                ensure!(
                    reserve.tokenAddress != Address::ZERO
                        && receipt != address(Address::ZERO)
                        && seen.insert(asset.clone())
                        && receipts.insert(receipt.clone()),
                    "Invalid/duplicate Aave reserve or aToken"
                );
                registry.recognize(&asset, &reserve.symbol, true);
                output.receipts.insert(receipt.clone());
                receipt_identities.insert((market_index, asset.clone()), receipt.clone());
                for (wallet, _) in self.config.wallets.iter().enumerate() {
                    // Unpledged aTokens do not appear in the configuration bitmap.
                    if self.receipt_is_candidate(discovery, wallet, &receipt) {
                        selected[market_index][wallet].insert(asset.clone());
                    }
                }
            }
            offset += 3;
            for (wallet, _) in self.config.wallets.iter().enumerate() {
                let bitmap = decode::<LendingPool::getUserConfigurationCall>(&roots[offset])?;
                let risk = decode::<LendingPool::getUserAccountDataCall>(&roots[offset + 1])?;
                ensure!(
                    risk.totalDebtBase == U256::ZERO || (0..128).any(|id| bitmap.bit(id * 2)),
                    "Aave account debt has no borrowing configuration"
                );
                risk_results.push((market_index, wallet, roots[offset + 1].clone()));
                for id in 0..128_u16 {
                    if !(bitmap.bit(usize::from(id) * 2) || bitmap.bit(usize::from(id) * 2 + 1)) {
                        continue;
                    }
                    if market.id == "v2-core" {
                        // V2 keeps the original dense reserve list; unlike V3,
                        // getReservesList does not remove dropped reserve slots.
                        let reserve = reserves
                            .get(usize::from(id))
                            .context("Aave V2 user bitmap references an unknown reserve")?;
                        selected[market_index][wallet].insert(address(reserve.tokenAddress));
                    } else {
                        indexed_reserves
                            .entry((market_index, id))
                            .or_default()
                            .push(wallet);
                    }
                }
                offset += 2;
            }
            reserves_by_market.push(reserves);
        }
        // V3 reserve IDs can contain holes. Resolve only set bitmap IDs at B;
        // never assume a compact API/directory index equals the on-chain ID.
        calls.clear();
        for (market, id) in indexed_reserves.keys() {
            calls.push(call(
                markets[*market].pool,
                LendingPool::getReserveAddressByIdCall { id: *id },
            )?);
        }
        for (((market, _), wallets), result) in indexed_reserves
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            let asset = decode::<LendingPool::getReserveAddressByIdCall>(&result)?;
            ensure!(
                asset != Address::ZERO
                    && reserves_by_market[market]
                        .iter()
                        .any(|reserve| reserve.tokenAddress == asset),
                "Aave user bitmap references an unknown reserve"
            );
            for wallet in wallets {
                selected[market][wallet].insert(address(asset));
            }
        }
        let mut queries = Vec::new();
        calls.clear();
        for (index, market) in markets.iter().enumerate() {
            let assets: BTreeSet<_> = selected[index].iter().flatten().cloned().collect();
            for asset in assets {
                calls.push(call(
                    market.provider,
                    DataProvider::getReserveTokensAddressesCall {
                        asset: Address::from_str(&asset)?,
                    },
                )?);
                queries.push(Query::Receipts {
                    market: index,
                    asset: asset.clone(),
                });
                for (wallet, owned) in selected[index].iter().enumerate() {
                    if !owned.contains(&asset) {
                        continue;
                    }
                    calls.push(call(
                        market.provider,
                        DataProvider::getUserReserveDataCall {
                            asset: Address::from_str(&asset)?,
                            user: Address::from_str(&self.config.wallets[wallet].address)?,
                        },
                    )?);
                    queries.push(Query::Balance {
                        market: index,
                        wallet,
                        asset: asset.clone(),
                    });
                }
            }
        }
        let mut results = self.multicall(&calls, block).await?;
        for (market, wallet, result) in risk_results {
            queries.push(Query::Risk { market, wallet });
            results.push(result);
        }
        let mut positions = BTreeMap::<(usize, usize), ProtocolPosition>::new();
        for (query, result) in queries.into_iter().zip(results) {
            match query {
                Query::Receipts { market, asset } => {
                    let tokens = decode::<DataProvider::getReserveTokensAddressesCall>(&result)?;
                    ensure!(
                        address(tokens.aTokenAddress)
                            == receipt_identities[&(market, asset.clone())],
                        "Aave aToken mapping differs from its directory"
                    );
                    ensure!(
                        tokens.aTokenAddress != Address::ZERO,
                        "Aave reserve has no aToken"
                    );
                    ensure!(
                        tokens.variableDebtTokenAddress != Address::ZERO,
                        "Aave reserve has no variable debt token"
                    );
                    for token in [
                        tokens.aTokenAddress,
                        tokens.stableDebtTokenAddress,
                        tokens.variableDebtTokenAddress,
                    ] {
                        if token != Address::ZERO {
                            output.receipts.insert(address(token));
                        }
                    }
                    // Record the underlying and canonical market in provenance.
                    for (wallet, _) in self.config.wallets.iter().enumerate() {
                        positions
                            .entry((market, wallet))
                            .or_insert_with(|| aave_position(markets[market], wallet))
                            .accounts
                            .push(asset.clone());
                    }
                }
                Query::Balance {
                    market,
                    wallet,
                    asset,
                } => {
                    let balance = decode::<DataProvider::getUserReserveDataCall>(&result)?;
                    let position = positions
                        .entry((market, wallet))
                        .or_insert_with(|| aave_position(markets[market], wallet));
                    if balance.currentATokenBalance != U256::ZERO {
                        position.legs.push(Leg {
                            mint: asset.clone(),
                            amount: balance.currentATokenBalance,
                            kind: if balance.usageAsCollateralEnabled {
                                "collateral"
                            } else {
                                "deposit"
                            },
                        });
                    }
                    let debt = balance
                        .currentStableDebt
                        .checked_add(balance.currentVariableDebt)
                        .context("Aave debt overflow")?;
                    if debt != U256::ZERO {
                        position.legs.push(Leg {
                            mint: asset.clone(),
                            amount: debt,
                            kind: "debt",
                        });
                    }
                    if balance.currentStableDebt != U256::ZERO {
                        position.details.push_str(&format!(
                            "\n{asset}: stable debt raw {} · variable debt raw {}",
                            balance.currentStableDebt, balance.currentVariableDebt
                        ));
                    }
                }
                Query::Risk { market, wallet } => {
                    let risk = decode::<LendingPool::getUserAccountDataCall>(&result)?;
                    ensure!(
                        risk.currentLiquidationThreshold <= U256::from(10000)
                            && risk.ltv <= U256::from(10000),
                        "Invalid Aave risk thresholds"
                    );
                    let position = positions
                        .entry((market, wallet))
                        .or_insert_with(|| aave_position(markets[market], wallet));
                    ensure!(
                        risk.totalDebtBase == U256::ZERO
                            || position
                                .legs
                                .iter()
                                .any(|leg| leg.kind == "debt" && leg.amount != U256::ZERO),
                        "Aave account debt is missing from selected reserves"
                    );
                    position.liquidation_ltv = (risk.currentLiquidationThreshold != U256::ZERO)
                        .then(|| abi::amount(risk.currentLiquidationThreshold, 4))
                        .transpose()?;
                    let health = if risk.healthFactor == U256::MAX {
                        "∞".into()
                    } else {
                        abi::amount(risk.healthFactor, 18)?.normalize().to_string()
                    };
                    position.details.push_str(&format!(
                        "\nProtocol oracle health factor {health} · max LTV {} bps · liquidation threshold {} bps",
                        risk.ltv, risk.currentLiquidationThreshold
                    ));
                }
            }
        }
        output.positions = positions
            .into_values()
            .filter(|position| !position.legs.is_empty())
            .collect();
        Ok(output)
    }
}

fn aave_position(market: &Market, wallet: usize) -> ProtocolPosition {
    ProtocolPosition {
        valuation_error: None,
        wallet,
        protocol: if market.id == "spark" {
            "SparkLend"
        } else if market.id.starts_with("neverland-") {
            "Neverland"
        } else {
            "Aave"
        },
        id: market.pool.into(),
        name: format!("{} lending", market.label),
        legs: Vec::new(),
        accounts: vec![market.pool.into(), market.provider.into()],
        details: format!(
            "{} · interest-accrued deposits and stable + variable debt at the same block. \
            Unpledged deposits are assets; reference LTV uses only collateral-enabled deposits. \
            Unclaimed incentive rewards are excluded.",
            market.label
        ),
        liquidation_ltv: None,
        ignored: false,
    }
}
