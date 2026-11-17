//! Bitcoin address balances from Esplora summaries, without transaction or
//! UTXO enumeration. Every refresh reads fresh confirmed and mempool counters.
mod api;
mod refresh;

use crate::{
    config::{BitcoinConfig, TokenFilter, bitcoin::canonical_address},
    http::Http,
    scheduling::Endpoint,
    tracker::{ChainAdapter, SourceResult},
};
use anyhow::Result;
use async_trait::async_trait;
use std::sync::Arc;

#[derive(Clone)]
pub struct Bitcoin {
    pub config: BitcoinConfig,
    filter: TokenFilter,
    http: Http,
    requests: Endpoint,
    network: Arc<tokio::sync::OnceCell<()>>,
}

impl Bitcoin {
    pub fn new(mut config: BitcoinConfig, filter: TokenFilter) -> Result<Self> {
        config.validate()?;
        for wallet in &mut config.wallets {
            wallet.address = canonical_address(&wallet.address)?;
        }
        Ok(Self {
            requests: Endpoint::new(config.max_in_flight),
            network: Arc::new(tokio::sync::OnceCell::new()),
            config,
            filter,
            http: Http::new()?,
        })
    }
}

#[async_trait]
impl ChainAdapter for Bitcoin {
    fn wallet_addresses(&self) -> Vec<String> {
        self.config
            .wallets
            .iter()
            .map(|wallet| wallet.address.clone())
            .collect()
    }

    fn for_wallet(&self, wallet: &str) -> Option<Arc<dyn ChainAdapter>> {
        let wanted = canonical_address(wallet).ok()?;
        let mut reader = self.clone();
        reader
            .config
            .wallets
            .retain(|wallet| wallet.address == wanted);
        (!reader.config.wallets.is_empty()).then(|| Arc::new(reader) as Arc<dyn ChainAdapter>)
    }

    async fn head(&self) -> Result<u64> {
        // A local cadence avoids waiting ten minutes for a block before
        // observing pending transfers or new USD quotes. This is not a block.
        Ok(jiff::Timestamp::now().as_second().try_into()?)
    }

    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult> {
        match self.refresh_snapshot(cursor).await {
            Ok(sources) => sources
                .into_iter()
                .map(|s| (format!("bitcoin/{}/{}", s.wallet, s.source), Ok(s)))
                .collect(),
            Err(error) => vec![("bitcoin/snapshot".into(), Err(error))],
        }
    }
}
