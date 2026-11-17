//! The single registration point for portfolio adapters and their cadences.
use super::adapter::{ChainAdapter, ChainRuntime};
use crate::{
    chains::{
        arbitrum::Arbitrum, avalanche::Avalanche, base::Base, bitcoin::Bitcoin, bsc::Bsc,
        ethereum::Ethereum, hyperliquid::Hyperliquid, lighter::Lighter, monad::Monad,
        robinhood::Robinhood, solana::Solana, thru::Thru,
    },
    config::{ChainSettings, Config},
};
use anyhow::Result;
use std::{sync::Arc, time::Duration};

pub fn adapters(config: &Config) -> Result<Vec<ChainRuntime>> {
    let registry_downloads = crate::chains::evm::RegistryDownloads::new()?;
    config
        .chains
        .iter()
        .map(|(id, config_chain)| {
            // Register new adapters here. The scheduler and aggregation stay shared.
            let (adapter, refresh_every, poll_interval_ms): (Arc<dyn ChainAdapter>, _, _) =
                match (id.as_str(), config_chain) {
                    ("bitcoin", ChainSettings::Bitcoin(chain)) => (
                        Arc::new(Bitcoin::new(chain.clone(), config.tokens.clone())?),
                        chain.refresh_every_seconds,
                        chain.poll_interval_ms,
                    ),
                    ("thru", ChainSettings::Thru(chain)) => (
                        Arc::new(Thru::new(chain.clone(), config.tokens.clone())?),
                        chain.refresh_every_slots,
                        chain.poll_interval_ms,
                    ),
                    ("solana", ChainSettings::Solana(chain)) => (
                        Arc::new(Solana::new(chain.clone(), config.tokens.clone())?),
                        chain.refresh_every_slots,
                        chain.poll_interval_ms,
                    ),
                    ("ethereum", ChainSettings::Ethereum(chain)) => (
                        Arc::new(
                            Ethereum::new(chain.clone(), config.tokens.clone())?
                                .with_registry_downloads(registry_downloads.clone()),
                        ),
                        chain.refresh_every_blocks,
                        chain.poll_interval_ms,
                    ),
                    ("avalanche", ChainSettings::Avalanche(chain)) => (
                        Arc::new(
                            Avalanche::new(chain.clone(), config.tokens.clone())?
                                .with_registry_downloads(registry_downloads.clone()),
                        ),
                        chain.refresh_every_blocks,
                        chain.poll_interval_ms,
                    ),
                    ("arbitrum", ChainSettings::Arbitrum(chain)) => (
                        Arc::new(
                            Arbitrum::new(chain.clone(), config.tokens.clone())?
                                .with_registry_downloads(registry_downloads.clone()),
                        ),
                        chain.refresh_every_blocks,
                        chain.poll_interval_ms,
                    ),
                    ("base", ChainSettings::Base(chain)) => (
                        Arc::new(
                            Base::new(chain.clone(), config.tokens.clone())?
                                .with_registry_downloads(registry_downloads.clone()),
                        ),
                        chain.refresh_every_blocks,
                        chain.poll_interval_ms,
                    ),
                    ("bsc", ChainSettings::Bsc(chain)) => (
                        Arc::new(
                            Bsc::new(chain.clone(), config.tokens.clone())?
                                .with_registry_downloads(registry_downloads.clone()),
                        ),
                        chain.refresh_every_blocks,
                        chain.poll_interval_ms,
                    ),
                    ("robinhood", ChainSettings::Robinhood(chain)) => (
                        Arc::new(
                            Robinhood::new(chain.clone(), config.tokens.clone())?
                                .with_registry_downloads(registry_downloads.clone()),
                        ),
                        chain.refresh_every_blocks,
                        chain.poll_interval_ms,
                    ),
                    ("monad", ChainSettings::Monad(chain)) => (
                        Arc::new(
                            Monad::new(chain.clone(), config.tokens.clone())?
                                .with_registry_downloads(registry_downloads.clone()),
                        ),
                        chain.refresh_every_blocks,
                        chain.poll_interval_ms,
                    ),
                    ("hyperliquid", ChainSettings::Hyperliquid(chain)) => (
                        Arc::new(Hyperliquid::new(chain.clone(), config.tokens.clone())?),
                        chain.refresh_every_blocks,
                        chain.poll_interval_ms,
                    ),
                    ("lighter", ChainSettings::Lighter(chain)) => (
                        Arc::new(Lighter::new(chain.clone(), config.tokens.clone())?),
                        chain.refresh_every_seconds,
                        chain.poll_interval_ms,
                    ),
                    _ => anyhow::bail!("Unsupported chain {id}"),
                };
            Ok(ChainRuntime {
                id: id.clone(),
                refresh_every,
                poll_interval: Duration::from_millis(poll_interval_ms),
                adapter,
                collection: config.collection.clone(),
            })
        })
        .collect()
}
