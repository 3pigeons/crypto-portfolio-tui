//! Ethereum mainnet adapter over the shared EVM portfolio engine.
pub(crate) mod activity;
pub use super::evm::{abi, prices, protocols};

use super::evm::{Evm, RegistryDownloads};
use crate::{
    config::{EthereumConfig, TokenFilter},
    tracker::{ChainAdapter, SourceResult},
};
use anyhow::Result;
use async_trait::async_trait;

#[derive(Clone)]
pub struct Ethereum {
    inner: Evm,
}
impl Ethereum {
    pub fn new(config: EthereumConfig, filter: TokenFilter) -> Result<Self> {
        Ok(Self {
            inner: Evm::new(config, filter)?,
        })
    }
    pub(crate) fn with_registry_downloads(mut self, downloads: RegistryDownloads) -> Self {
        self.inner = self.inner.with_registry_downloads(downloads);
        self
    }
}
#[async_trait]
impl ChainAdapter for Ethereum {
    fn wallet_addresses(&self) -> Vec<String> {
        self.inner.wallet_addresses()
    }
    fn for_wallet(&self, wallet: &str) -> Option<std::sync::Arc<dyn ChainAdapter>> {
        self.inner.for_wallet(wallet)
    }

    fn activity_reader(
        self: std::sync::Arc<Self>,
        config: &crate::config::ActivityConfig,
        http: crate::http::Http,
    ) -> Result<Option<std::sync::Arc<dyn crate::activity::ActivityReader>>> {
        activity::reader(http, config)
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
