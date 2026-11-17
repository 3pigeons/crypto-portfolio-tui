//! Read identities, quantities and metadata at the selected canonical block.
use crate::chains::evm::{
    Evm,
    abi::{Call3, ERC20, MULTICALL, Multicall3, NATIVE_CURRENCY},
    bootstrap::Registry,
    network::Network,
    prices::Price,
    rpc::Block,
};
use crate::model::TokenTrust;
use alloy_primitives::{Address, U256};
use alloy_sol_types::SolCall;
use anyhow::Result;
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

use super::{CollectedPositions, Holding, Metadata};
use crate::chains::evm::reconciliation::SessionDiscovery;
impl Evm {
    pub(super) async fn collect_at_block(
        &self,
        block: &Block,
        registry: &mut Registry,
        discovery: &mut SessionDiscovery,
    ) -> Result<(CollectedPositions, BTreeMap<String, Price>)> {
        let activity = self.refresh_wallet_activity(discovery, block).await?;
        let protocols = self
            .read_protocols(block, registry, discovery, &activity)
            .await?;
        let mut notices = vec![Vec::new(); self.config.wallets.len()];
        for wallet in &mut notices {
            wallet.extend(protocols.notices.iter().cloned());
        }
        if let Some(error) = &registry.error {
            for wallet in &mut notices {
                wallet.push(error.clone());
            }
        }
        // Also reconcile token identities learned from this wallet's on-chain
        // positions. Indexes can omit nonstandard/rebasing pool tokens.
        discovery
            .wallet_tokens
            .resize_with(self.config.wallets.len(), BTreeSet::new);
        for position in &protocols.positions {
            discovery.wallet_tokens[position.wallet].extend(
                position
                    .accounts
                    .iter()
                    .filter(|account| registry.tokens.contains_key(*account))
                    .cloned(),
            );
            discovery.wallet_tokens[position.wallet]
                .extend(position.legs.iter().map(|leg| leg.mint.clone()));
        }
        let holdings = self
            .read_balances(
                registry,
                &protocols.receipts,
                block,
                &mut notices,
                discovery,
            )
            .await?;
        let mut contracts: BTreeSet<_> = holdings
            .iter()
            .map(|holding| holding.address.clone())
            .collect();
        contracts.extend(
            protocols
                .positions
                .iter()
                .flat_map(|position| &position.legs)
                .map(|leg| leg.mint.clone()),
        );
        if self.network == Network::Base {
            // Quotes depend on held identities, not decimals. Metadata remains
            // authoritative for amounts and price-decimal validation after the join.
            let (metadata, quotes) = crate::scheduling::settle(
                (
                    "token metadata",
                    self.read_metadata(registry, &contracts, block),
                ),
                (
                    "reference prices",
                    self.fetch_raw_position_prices(registry, &holdings, &protocols),
                ),
            )
            .await;
            let mut collected =
                self.build_positions(block, registry, holdings, metadata?, protocols, notices)?;
            let prices = self.resolve_position_prices(&mut collected, quotes);
            Ok((collected, prices))
        } else {
            let metadata = self.read_metadata(registry, &contracts, block).await?;
            let mut collected =
                self.build_positions(block, registry, holdings, metadata, protocols, notices)?;
            let prices = self.fetch_position_prices(&mut collected).await;
            Ok((collected, prices))
        }
    }
    async fn read_balances(
        &self,
        registry: &Registry,
        receipts: &BTreeSet<String>,
        block: &Block,
        notices: &mut [Vec<String>],
        discovery: &crate::chains::evm::reconciliation::SessionDiscovery,
    ) -> Result<Vec<Holding>> {
        let mut calls = Vec::new();
        let mut keys = Vec::new();
        for (wallet_index, wallet) in self.config.wallets.iter().enumerate() {
            let wallet = Address::from_str(&wallet.address)?;
            calls.push(Call3 {
                target: Address::from_str(MULTICALL)?,
                allowFailure: false,
                callData: Multicall3::getEthBalanceCall { wallet }.abi_encode().into(),
            });
            keys.push((wallet_index, NATIVE_CURRENCY.to_owned()));
            for address in registry
                .tokens
                .keys()
                .filter(|address| !receipts.contains(*address))
                .filter(|address| {
                    discovery.wallet_inventory_available.get(wallet_index) != Some(&true)
                        || self.receipt_is_candidate(discovery, wallet_index, address)
                })
            {
                calls.push(Call3 {
                    target: Address::from_str(address)?,
                    allowFailure: true,
                    callData: ERC20::balanceOfCall { wallet }.abi_encode().into(),
                });
                keys.push((wallet_index, address.clone()));
            }
        }
        let results = self.multicall(&calls, block).await?;
        let mut holdings = Vec::new();
        for ((wallet, address), result) in keys.into_iter().zip(results) {
            let raw = if !result.success {
                None
            } else if address == NATIVE_CURRENCY {
                Multicall3::getEthBalanceCall::abi_decode_returns_validate(&result.returnData).ok()
            } else {
                ERC20::balanceOfCall::abi_decode_returns_validate(&result.returnData).ok()
            };
            match raw {
                Some(raw) if raw != U256::ZERO => holdings.push(Holding {
                    wallet,
                    address,
                    raw,
                }),
                Some(_) => {}
                None if address == NATIVE_CURRENCY => {
                    anyhow::bail!("EVM native balance read failed")
                }
                None => notices[wallet].push(format!(
                    "ERC-20 balanceOf unavailable for {address}; holdings are unknown"
                )),
            }
        }
        Ok(holdings)
    }

    async fn read_metadata(
        &self,
        registry: &Registry,
        contracts: &BTreeSet<String>,
        block: &Block,
    ) -> Result<BTreeMap<String, Metadata>> {
        let mut calls = Vec::new();
        let mut keys = Vec::new();
        for address in contracts
            .iter()
            .filter(|address| address.as_str() != NATIVE_CURRENCY)
        {
            let target = Address::from_str(address)?;
            calls.push(Call3 {
                target,
                allowFailure: true,
                callData: ERC20::decimalsCall {}.abi_encode().into(),
            });
            keys.push((address, false));
            if registry
                .tokens
                .get(address)
                .is_none_or(|token| token.trust != TokenTrust::Verified)
            {
                calls.push(Call3 {
                    target,
                    allowFailure: true,
                    callData: ERC20::symbolCall {}.abi_encode().into(),
                });
                keys.push((address, true));
            }
        }
        let results = self.multicall(&calls, block).await?;
        let mut metadata = BTreeMap::<String, Metadata>::new();
        for ((address, symbol), result) in keys.into_iter().zip(results) {
            let info = metadata.entry(address.clone()).or_default();
            if !result.success {
                continue;
            }
            if symbol {
                info.symbol = ERC20::symbolCall::abi_decode_returns_validate(&result.returnData)
                    .ok()
                    .map(|value| value.chars().filter(|c| !c.is_control()).take(32).collect());
            } else {
                info.decimals =
                    ERC20::decimalsCall::abi_decode_returns_validate(&result.returnData).ok();
            }
        }
        Ok(metadata)
    }
}
