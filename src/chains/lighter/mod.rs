//! Lighter Core latest-state portfolios. All enabled account reads publish
//! together; API responses never claim a common on-chain block.
mod api;
mod positions;
mod refresh;
mod staking;

use crate::{
    config::{LighterConfig, TokenFilter},
    http::Http,
    scheduling::Endpoint,
    tracker::{ChainAdapter, SourceResult},
};
use anyhow::Result;
use async_trait::async_trait;

#[derive(Clone)]
pub struct Lighter {
    pub config: LighterConfig,
    filter: TokenFilter,
    http: Http,
    requests: Endpoint,
}

impl Lighter {
    pub fn new(mut config: LighterConfig, filter: TokenFilter) -> Result<Self> {
        config.validate()?;
        for wallet in &mut config.wallets {
            wallet.address.make_ascii_lowercase();
        }
        Ok(Self {
            requests: Endpoint::new(config.max_in_flight),
            config,
            filter,
            http: Http::new()?,
        })
    }
}

#[async_trait]
impl ChainAdapter for Lighter {
    fn wallet_addresses(&self) -> Vec<String> {
        self.config
            .wallets
            .iter()
            .map(|wallet| wallet.address.clone())
            .collect()
    }
    fn for_wallet(&self, wallet: &str) -> Option<std::sync::Arc<dyn ChainAdapter>> {
        let mut reader = self.clone();
        reader
            .config
            .wallets
            .retain(|configured| configured.address == wallet);
        if reader.config.wallets.is_empty() {
            return None;
        }
        Some(std::sync::Arc::new(reader))
    }

    async fn head(&self) -> Result<u64> {
        // Cadence only. No HTTP poll and no claim that this is a Lighter block.
        Ok(jiff::Timestamp::now().as_second().try_into()?)
    }

    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult> {
        match self.refresh_snapshot(cursor).await {
            Ok(sources) => sources
                .into_iter()
                .map(|s| (format!("lighter/{}/{}", s.wallet, s.source), Ok(s)))
                .collect(),
            Err(error) => vec![("lighter/snapshot".into(), Err(error))],
        }
    }
}
