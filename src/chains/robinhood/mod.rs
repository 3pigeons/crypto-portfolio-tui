//! Robinhood mainnet adapter. Quantities and canonical-state guards use the shared
//! EVM engine; this module supplies verified Robinhood-specific deployments.
pub(crate) mod bootstrap;
pub mod deployments;

use super::evm::{Evm, RegistryDownloads, network::Network};
use crate::{
    config::{RobinhoodConfig, TokenFilter},
    tracker::{ChainAdapter, SourceResult},
};
use anyhow::Result;
use async_trait::async_trait;

#[derive(Clone)]
pub struct Robinhood {
    inner: Evm,
}

impl Robinhood {
    pub(crate) fn with_registry_downloads(mut self, downloads: RegistryDownloads) -> Self {
        self.inner = self.inner.with_registry_downloads(downloads);
        self
    }

    pub fn new(config: RobinhoodConfig, filter: TokenFilter) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            inner: Evm::for_network(config.evm_config(), filter, Network::Robinhood)?,
        })
    }
}

#[async_trait]
impl ChainAdapter for Robinhood {
    fn wallet_addresses(&self) -> Vec<String> {
        self.inner.wallet_addresses()
    }
    fn for_wallet(&self, wallet: &str) -> Option<std::sync::Arc<dyn ChainAdapter>> {
        self.inner.for_wallet(wallet)
    }

    async fn bootstrap(&self) {
        self.inner.bootstrap().await;
    }
    async fn head(&self) -> Result<u64> {
        self.inner.head().await
    }
    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult> {
        self.inner.read_sources(cursor).await
    }
}
