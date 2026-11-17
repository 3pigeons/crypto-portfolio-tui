//! Compound III's view getters accrue base interest to the block timestamp.
//! The canonical wallet bitmap selects collateral; quantities use the same hash.
use super::{Leg, ProtocolPosition, ProtocolRead, address, call, decode};
use crate::chains::evm::{Evm, bootstrap::Registry, rpc::Block};
use alloy_primitives::{Address, U256};
use alloy_sol_types::sol;
use anyhow::{Result, ensure};
use std::{collections::BTreeSet, str::FromStr};

sol! {
    struct AssetInfo {
        uint8 offset;
        address asset;
        address priceFeed;
        uint64 scale;
        uint64 borrowCollateralFactor;
        uint64 liquidateCollateralFactor;
        uint64 liquidationFactor;
        uint128 supplyCap;
    }
    interface Comet {
        function userBasic(address account) external view returns(int104 principal,uint64 baseTrackingIndex,uint64 baseTrackingAccrued,uint16 assetsIn,uint8 reserved);
        function baseToken() external view returns (address);
        function numAssets() external view returns (uint8);
        function getAssetInfo(uint8 index) external view returns (AssetInfo memory);
        function balanceOf(address account) external view returns (uint256);
        function borrowBalanceOf(address account) external view returns (uint256);
        function collateralBalanceOf(address account, address asset) external view returns (uint128);
    }
}

pub struct Market {
    pub id: &'static str,
    pub label: &'static str,
    pub comet: &'static str,
    pub base: &'static str,
}

// compound-finance/comet deployments/mainnet/{usdc,weth,usdt}/roots.json.
pub const MARKETS: &[Market] = &[
    Market {
        id: "usdc",
        label: "USDC",
        comet: "0xc3d688b66703497daa19211eedff47f25384cdc3",
        base: "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48",
    },
    Market {
        id: "weth",
        label: "WETH",
        comet: "0xa17581a9e3356d9a858b789d68b4d866e593ae94",
        base: "0xc02aaa39b223fe8d0a0e5c4f27ead9083c756cc2",
    },
    Market {
        id: "usdt",
        label: "USDT",
        comet: "0x3afdc9bca9213a35503b077a6072f3d0d5ab0840",
        base: "0xdac17f958d2ee523a2206206994597c13d831ec7",
    },
];

impl Evm {
    pub(super) async fn read_compound(
        &self,
        block: &Block,
        registry: &mut Registry,
    ) -> Result<ProtocolRead> {
        let markets: Vec<_> = self
            .network
            .compound_markets()
            .iter()
            .filter(|market| {
                self.config
                    .protocols
                    .compound_markets
                    .iter()
                    .any(|id| id == market.id)
            })
            .collect();
        let mut calls = Vec::new();
        for market in &markets {
            calls.push(call(market.comet, Comet::baseTokenCall {})?);
            calls.push(call(market.comet, Comet::numAssetsCall {})?);
            for wallet in &self.config.wallets {
                calls.push(call(
                    market.comet,
                    Comet::userBasicCall {
                        account: Address::from_str(&wallet.address)?,
                    },
                )?);
            }
        }
        let mut roots = self.multicall(&calls, block).await?.into_iter();
        let mut masks = Vec::new();
        let mut active = Vec::new();
        let mut selected = Vec::new();
        calls.clear();
        for market in &markets {
            ensure!(
                address(decode::<Comet::baseTokenCall>(
                    &roots.next().expect("complete batch")
                )?) == market.base,
                "Compound v3 base token mismatch"
            );
            registry.recognize(market.base, market.label, true);
            let count = decode::<Comet::numAssetsCall>(&roots.next().expect("complete batch"))?;
            ensure!(count <= 24, "Unsupported Compound collateral bitmap width");
            let mut wallet_masks = Vec::new();
            let mut wallet_active = Vec::new();
            for _ in &self.config.wallets {
                let user = decode::<Comet::userBasicCall>(&roots.next().expect("complete batch"))?;
                // Extended Comet uses the reserved byte for collateral slots 16–23.
                let mask = u32::from(user.assetsIn) | (u32::from(user.reserved) << 16);
                ensure!(
                    mask >> count == 0,
                    "Compound user bitmap references an unknown asset"
                );
                wallet_masks.push(mask);
                wallet_active.push(user.principal != Default::default() || mask != 0);
            }
            let indices: Vec<_> = (0..count)
                .filter(|i| wallet_masks.iter().any(|mask| mask & (1_u32 << i) != 0))
                .collect();
            for index in &indices {
                calls.push(call(
                    market.comet,
                    Comet::getAssetInfoCall { index: *index },
                )?);
            }
            masks.push(wallet_masks);
            active.push(wallet_active);
            selected.push(indices);
        }
        let mut catalog = self.multicall(&calls, block).await?.into_iter();
        let mut collaterals = Vec::new();
        for (market, indices) in markets.iter().zip(selected) {
            let mut assets = Vec::new();
            let mut seen = BTreeSet::new();
            for index in indices {
                let info =
                    decode::<Comet::getAssetInfoCall>(&catalog.next().expect("complete batch"))?;
                let mint = address(info.asset);
                ensure!(
                    info.offset == index
                        && info.asset != Address::ZERO
                        && mint != market.base
                        && seen.insert(mint.clone()),
                    "Invalid/duplicate Compound collateral"
                );
                registry.recognize(&mint, "Compound collateral", true);
                assets.push((index, info.asset));
            }
            collaterals.push(assets);
        }
        calls.clear();
        for (market_index, (market, assets)) in markets.iter().zip(&collaterals).enumerate() {
            for (wallet_index, wallet) in self.config.wallets.iter().enumerate() {
                if !active[market_index][wallet_index] {
                    continue;
                }
                let account = Address::from_str(&wallet.address)?;
                calls.push(call(market.comet, Comet::balanceOfCall { account })?);
                calls.push(call(market.comet, Comet::borrowBalanceOfCall { account })?);
                for (index, asset) in assets {
                    if masks[market_index][wallet_index] & (1_u32 << index) != 0 {
                        calls.push(call(
                            market.comet,
                            Comet::collateralBalanceOfCall {
                                account,
                                asset: *asset,
                            },
                        )?);
                    }
                }
            }
        }
        let mut balances = self.multicall(&calls, block).await?.into_iter();
        let mut output = ProtocolRead::default();
        for (market_index, (market, assets)) in markets.iter().zip(&collaterals).enumerate() {
            output.receipts.insert(market.comet.into());
            for wallet in 0..self.config.wallets.len() {
                if !active[market_index][wallet] {
                    continue;
                }
                let supply =
                    decode::<Comet::balanceOfCall>(&balances.next().expect("complete batch"))?;
                let debt = decode::<Comet::borrowBalanceOfCall>(
                    &balances.next().expect("complete batch"),
                )?;
                ensure!(
                    supply == U256::ZERO || debt == U256::ZERO,
                    "Compound base supply/debt overlap"
                );
                let mut legs = Vec::new();
                for (amount, kind) in [(supply, "deposit"), (debt, "debt")] {
                    if amount != U256::ZERO {
                        legs.push(Leg {
                            mint: market.base.into(),
                            amount,
                            kind,
                        });
                    }
                }
                for (index, asset) in assets {
                    if masks[market_index][wallet] & (1_u32 << index) == 0 {
                        continue;
                    }
                    let amount = decode::<Comet::collateralBalanceOfCall>(
                        &balances.next().expect("complete batch"),
                    )?;
                    if amount != 0 {
                        legs.push(Leg {
                            mint: address(*asset),
                            amount: U256::from(amount),
                            kind: "collateral",
                        });
                    }
                }
                if !legs.is_empty() {
                    let mut accounts = vec![market.comet.into(), market.base.into()];
                    accounts.extend(legs.iter().map(|leg| leg.mint.clone()));
                    accounts.sort();
                    accounts.dedup();
                    output.positions.push(ProtocolPosition {
                        valuation_error: None,
                        wallet,
                        protocol: "Compound v3",
                        id: market.comet.into(),
                        name: format!("{} lending", market.label),
                        legs,
                        accounts,
                        details: format!(
                            "Compound III {} · Comet {} · base supply/debt from interest-accrued view getters; \
                            collateral from on-chain balances. Unclaimed COMP incentives excluded.",
                            market.label, market.comet
                        ),
                        liquidation_ltv: None,
                        ignored: false,
                    });
                }
            }
        }
        Ok(output)
    }
}
