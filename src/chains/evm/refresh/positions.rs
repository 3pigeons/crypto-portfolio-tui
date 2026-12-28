//! Construct normalized wallet/protocol positions from collected raw quantities.
use crate::chains::evm::{
    Evm,
    abi::{self, NATIVE_CURRENCY},
    bootstrap::Registry,
    rpc::Block,
};
use crate::model::{AssetComponent, Position, SourceSnapshot, TokenTrust};
use anyhow::{Context, Result};
use jiff::Timestamp;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

use super::{CollectedPositions, Holding, Metadata};
use crate::chains::evm::protocols::ProtocolRead;
impl Evm {
    pub(super) fn build_positions(
        &self,
        block: &Block,
        registry: &Registry,
        holdings: Vec<Holding>,
        metadata: BTreeMap<String, Metadata>,
        protocols: ProtocolRead,
        mut notices: Vec<Vec<String>>,
    ) -> Result<CollectedPositions> {
        let now = Timestamp::now();
        let identity_sources = if self.network != crate::chains::evm::network::Network::Ethereum {
            " · wallet discovery: chain-specific curated token catalog and configured contracts; protocol identities from canonical deployments / Morpho"
        } else if self.config.protocols.curve
            || self.config.protocols.convex
            || self.config.protocols.pendle
            || self.config.protocols.aave
            || self.config.protocols.spark
            || self.config.protocols.maple
            || self.config.protocols.fluid
        {
            " · wallet identities: Routescan and protocol APIs"
        } else {
            ""
        };
        let price_sources = if self.config.protocols.gmx {
            "DefiLlama and GMX Reader reference prices fetched separately"
        } else {
            "DefiLlama reference prices fetched separately"
        };
        let freshness = format!(
            "On-chain block {} · hash {:#x} · block timestamp {} · {price_sources}{identity_sources}",
            block.number, block.hash, block.timestamp
        );
        let mut sources: Vec<_> = self
            .config
            .wallets
            .iter()
            .enumerate()
            .map(|(index, wallet)| SourceSnapshot {
                chain: self.network.slug().into(),
                wallet: wallet.address.clone(),
                label: wallet.label.clone(),
                source: "Wallet".into(),
                cursor: block.number,
                state_cursor: Some(block.number),
                fetched_at: now,
                positions: Vec::new(),
                notices: std::mem::take(&mut notices[index]),
                freshness: freshness.clone(),
            })
            .collect();
        for holding in holdings {
            let native = holding.address == NATIVE_CURRENCY;
            let token = registry.tokens.get(&holding.address);
            let info = metadata.get(&holding.address);
            let decimals = if native {
                Some(18)
            } else {
                info.and_then(|info| info.decimals)
            };
            let amount = decimals
                .context("ERC-20 decimals call failed")
                .and_then(|decimals| abi::amount(holding.raw, decimals));
            let valuation_error = amount.as_ref().err().map(|error| format!("{error:#}"));
            let trust = if native {
                TokenTrust::Native
            } else {
                token.context("Token missing from inventory")?.trust
            };
            let symbol = if native {
                self.network.native_symbol().into()
            } else {
                info.and_then(|info| info.symbol.clone())
                    .unwrap_or_else(|| token.unwrap().symbol.clone())
            };
            let identity = if native {
                format!("Native {}", self.network.native_symbol())
            } else {
                format!("Contract {}", holding.address)
            };
            let decimals_label = decimals
                .map(|value| value.to_string())
                .unwrap_or_else(|| "unavailable".into());
            let details = format!(
                "{identity} · {trust:?} · exact raw balance {} · decimals {decimals_label}\n{} block {} · hash {:#x}\nNative currency and curated ERC-20 inventory; contracts outside the startup list require explicit configuration. Protocol custody is reported in the separate protocol rows; receipt tokens recognized there are excluded from raw wallet totals.",
                holding.raw,
                self.network.name(),
                block.number,
                block.hash
            );
            let mut accounts = vec![self.config.wallets[holding.wallet].address.clone()];
            if !native {
                accounts.push(holding.address.clone());
            }
            sources[holding.wallet].positions.push(Position {
                id: holding.address.clone(),
                name: symbol,
                mint: Some(holding.address.clone()),
                amount: amount.ok(),
                reserved_amount: None,
                accounts,
                components: Vec::new(),
                valuation_error,
                assets_usd: None,
                debt_usd: Some(Decimal::ZERO),
                net_usd: None,
                price_usd: None,
                price_slot: None,
                price_source: None,
                details,
                ignored: self.filter.ignore.contains(&holding.address),
                trust: Some(trust),
                ltv: None,
                liquidation_ltv: None,
            });
        }
        let mut protocol_sources = BTreeMap::<(usize, &str), SourceSnapshot>::new();
        for raw in protocols.positions {
            let mut position = Position {
                id: raw.id,
                name: raw.name,
                mint: None,
                amount: None,
                accounts: raw.accounts,
                components: Vec::new(),
                reserved_amount: None,
                valuation_error: raw.valuation_error,
                assets_usd: None,
                debt_usd: None,
                net_usd: None,
                price_usd: None,
                price_slot: None,
                price_source: None,
                details: raw.details,
                ignored: raw.ignored,
                trust: None,
                ltv: None,
                liquidation_ltv: raw.liquidation_ltv,
            };
            for leg in raw.legs {
                let info = metadata.get(&leg.mint);
                let decimals = if leg.mint == NATIVE_CURRENCY {
                    Some(18)
                } else {
                    info.and_then(|info| info.decimals)
                };
                let amount = decimals
                    .context("Protocol token decimals unavailable")
                    .and_then(|decimals| abi::amount(leg.amount, decimals));
                match amount {
                    Ok(amount) => {
                        let token = registry.tokens.get(&leg.mint);
                        position.components.push(AssetComponent {
                            mint: leg.mint.clone(),
                            symbol: info
                                .and_then(|info| info.symbol.clone())
                                .or_else(|| token.map(|token| token.symbol.clone()))
                                .unwrap_or_else(|| {
                                    if leg.mint == NATIVE_CURRENCY {
                                        self.network.native_symbol().into()
                                    } else {
                                        leg.mint.clone()
                                    }
                                }),
                            amount,
                            kind: leg.kind.into(),
                            trust: if leg.mint == NATIVE_CURRENCY {
                                TokenTrust::Native
                            } else {
                                token
                                    .map(|token| token.trust)
                                    .unwrap_or(TokenTrust::Unverified)
                            },
                            price_usd: None,
                            price_slot: None,
                            price_source: None,
                            value_usd: None,
                        });
                    }
                    Err(error) => {
                        position.valuation_error = Some(format!("{}: {error:#}", leg.mint));
                        position.details.push_str(&format!(
                            "\n{}: exact raw {} units of {} cannot be converted",
                            leg.kind, leg.amount, leg.mint
                        ));
                    }
                }
            }
            let source = protocol_sources
                .entry((raw.wallet, raw.protocol))
                .or_insert_with(|| {
                    let wallet = &self.config.wallets[raw.wallet];
                    SourceSnapshot {
                        chain: self.network.slug().into(),
                        wallet: wallet.address.clone(),
                        label: wallet.label.clone(),
                        source: raw.protocol.into(),
                        cursor: block.number,
                        state_cursor: Some(block.number),
                        fetched_at: now,
                        positions: Vec::new(),
                        notices: Vec::new(),
                        freshness: freshness.clone(),
                    }
                });
            source.positions.push(position);
        }
        sources.extend(protocol_sources.into_values());
        Ok(CollectedPositions {
            sources,
            metadata,
            protocol_prices: protocols.prices,
        })
    }
}
