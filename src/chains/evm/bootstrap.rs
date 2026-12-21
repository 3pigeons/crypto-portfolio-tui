//! Immutable identity policy is loaded once; no balances or prices are cached.
mod downloads;
pub(crate) use downloads::RegistryDownloads;

use super::{Evm, abi::NATIVE_CURRENCY, network::Network};
use crate::{config::valid_ethereum_address, model::TokenTrust};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::OnceCell;

#[derive(Default)]
pub(super) struct BootstrapState {
    // Once discovery has worked, an API capability failure must never discard
    // previously learned Morpho claims from a newer chain snapshot.
    pub morpho_inventory_seen: std::sync::atomic::AtomicBool,
    pub registry: OnceCell<Arc<Registry>>,
    pub mainnet: OnceCell<()>,
    pub legacy_v4_indexer_denied: std::sync::atomic::AtomicBool,
    pub curve: OnceCell<Arc<Vec<super::protocols::discovery::CurvePool>>>,
    pub pendle: OnceCell<Arc<Vec<super::protocols::discovery::PendleMarket>>>,
    pub convex: OnceCell<Arc<Vec<super::protocols::convex::ConvexPool>>>,
}

#[derive(Clone)]
pub(crate) struct Token {
    pub symbol: String,
    pub trust: TokenTrust,
}
#[derive(Clone)]
pub(crate) struct Registry {
    pub tokens: BTreeMap<String, Token>,
    pub error: Option<String>,
}

impl Registry {
    pub fn recognize(&mut self, address: &str, symbol: &str, trusted: bool) {
        self.tokens
            .entry(address.to_ascii_lowercase())
            .and_modify(|token| {
                if trusted && token.trust == TokenTrust::Unverified {
                    token.trust = TokenTrust::Verified;
                    token.symbol = symbol.into();
                }
            })
            .or_insert_with(|| Token {
                symbol: symbol
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(32)
                    .collect(),
                trust: if trusted {
                    TokenTrust::Verified
                } else {
                    TokenTrust::Unverified
                },
            });
    }
    fn add_core_tokens(&mut self, network: Network) -> Result<()> {
        let catalog = match network {
            Network::Ethereum => include_str!("../../../data/ethereum-core-tokens.json"),
            Network::Avalanche => include_str!("../../../data/avalanche-core-tokens.json"),
            Network::Arbitrum => include_str!("../../../data/arbitrum-core-tokens.json"),
            Network::Base => include_str!("../../../data/base-core-tokens.json"),
            Network::Monad => include_str!("../../../data/monad-core-tokens.json"),
            Network::Bsc => include_str!("../../../data/bsc-core-tokens.json"),
            Network::Robinhood => include_str!("../../../data/robinhood-core-tokens.json"),
        };
        let value = serde_json::from_str(catalog).context("Invalid bundled EVM token catalog")?;
        for (address, token) in Self::parse(&value, network)?.tokens {
            self.tokens.entry(address).or_insert(token);
        }
        Ok(())
    }

    pub fn parse(value: &Value, network: Network) -> Result<Self> {
        if network == Network::Robinhood && value.get("assets").is_some() {
            let tokens = crate::chains::robinhood::bootstrap::token_list(value)?;
            return Self::parse(&tokens, network);
        }
        let rows = value["tokens"]
            .as_array()
            .context("Invalid EVM token list")?;
        ensure!(rows.len() <= 50_000, "EVM token list is unexpectedly large");
        let mut tokens = BTreeMap::new();
        for row in rows
            .iter()
            .filter(|row| row["chainId"].as_u64() == Some(network.chain_id()))
        {
            let address = row["address"]
                .as_str()
                .context("Token list entry has no address")?;
            ensure!(
                valid_ethereum_address(address),
                "Invalid EVM registry address"
            );
            let address = address.to_ascii_lowercase();
            // Monad's official list includes native MON at the zero address.
            // Native currency is read through Multicall, never ERC-20 balanceOf.
            if network == Network::Monad && address == "0x0000000000000000000000000000000000000000"
            {
                continue;
            }
            ensure!(
                address != NATIVE_CURRENCY,
                "Native currency sentinel cannot be a token contract"
            );
            let symbol = row["symbol"]
                .as_str()
                .context("Token list entry has no symbol")?
                .chars()
                .filter(|c| !c.is_control())
                .take(32)
                .collect();
            ensure!(
                tokens
                    .insert(
                        address,
                        Token {
                            symbol,
                            trust: TokenTrust::Verified
                        }
                    )
                    .is_none(),
                "Duplicate EVM registry address"
            );
        }
        ensure!(
            !tokens.is_empty(),
            "EVM token list contains no mainnet tokens"
        );
        Ok(Self {
            tokens,
            error: None,
        })
    }
}

impl Evm {
    pub(super) async fn registry(&self) -> Arc<Registry> {
        self.bootstrap_state
            .registry
            .get_or_init(|| async {
                let result = async {
                    let value = self
                        .registry_downloads
                        .get(&self.config.tokens.registry_url)
                        .await?;
                    Registry::parse(&value, self.network)
                }
                .await;
                let mut registry = result.unwrap_or_else(|error| Registry {
                    tokens: BTreeMap::new(),
                    error: Some(format!("EVM startup token list: {error:#}")),
                });
                if let Err(error) = registry.add_core_tokens(self.network) {
                    let message = format!("EVM core token catalog: {error:#}");
                    match &mut registry.error {
                        Some(error) => {
                            error.push_str("; ");
                            error.push_str(&message);
                        }
                        None => registry.error = Some(message),
                    }
                }
                for address in self
                    .config
                    .tokens
                    .extra
                    .iter()
                    .chain(&self.filter.include)
                    .chain(&self.filter.allow)
                {
                    if !valid_ethereum_address(address) {
                        continue;
                    }
                    let address = address.to_ascii_lowercase();
                    if address == NATIVE_CURRENCY {
                        continue;
                    }
                    registry
                        .tokens
                        .entry(address.clone())
                        .or_insert_with(|| Token {
                            symbol: format!("{}…{}", &address[..8], &address[address.len() - 4..]),
                            trust: TokenTrust::Unverified,
                        });
                }
                for (address, token) in &mut registry.tokens {
                    if self.filter.allow.contains(address) {
                        token.trust = TokenTrust::UserAllowed;
                    }
                }
                Arc::new(registry)
            })
            .await
            .clone()
    }

    pub(crate) async fn ensure_network(&self) -> Result<()> {
        self.bootstrap_state
            .mainnet
            .get_or_try_init(|| async {
                let id =
                    super::rpc::quantity(&self.rpc("eth_chainId", serde_json::json!([])).await?)?;
                ensure!(
                    id == self.network.chain_id(),
                    "{} endpoint must be mainnet (chain ID {}), received {id}",
                    self.network.name(),
                    self.network.chain_id()
                );
                Ok::<_, anyhow::Error>(())
            })
            .await?;
        Ok(())
    }
}
