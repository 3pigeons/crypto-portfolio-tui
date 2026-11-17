//! Monad mainnet adapter. Quantities and canonical-state guards use the shared
//! EVM engine; this module supplies verified Monad-specific deployments.
mod activity;
pub mod deployments;
pub mod staking;

use super::evm::{Evm, RegistryDownloads, network::Network};
use crate::{
    config::{MonadConfig, TokenFilter},
    tracker::{ChainAdapter, SourceResult},
};
use anyhow::Result;
use async_trait::async_trait;

#[derive(Clone)]
pub struct Monad {
    inner: Evm,
    history_rpc: Evm,
    history_options: crate::config::MonadActivityConfig,
}

impl Monad {
    pub(crate) fn with_registry_downloads(mut self, downloads: RegistryDownloads) -> Self {
        self.inner = self.inner.with_registry_downloads(downloads);
        self
    }

    pub fn new(config: MonadConfig, filter: TokenFilter) -> Result<Self> {
        config.validate()?;
        let inner = Evm::for_network(config.evm_config(), filter.clone(), Network::Monad)?;
        let history_rpc = match &config.activity.rpc_url {
            Some(url) if url.trim_end_matches('/') != config.rpc_url.trim_end_matches('/') => {
                let mut history_config = config.evm_config();
                history_config.rpc_url.clone_from(url);
                // Only RPC/network helpers are used: this endpoint never
                // bootstraps a second registry or portfolio worker.
                Evm::for_network(history_config, filter, Network::Monad)?
            }
            _ => inner.clone(),
        };
        Ok(Self {
            inner,
            history_rpc,
            history_options: config.activity,
        })
    }
}

#[async_trait]
impl ChainAdapter for Monad {
    fn wallet_addresses(&self) -> Vec<String> {
        self.inner.wallet_addresses()
    }
    fn for_wallet(&self, wallet: &str) -> Option<std::sync::Arc<dyn ChainAdapter>> {
        self.inner.for_wallet(wallet)
    }

    fn activity_reader(
        self: std::sync::Arc<Self>,
        _config: &crate::config::ActivityConfig,
        _http: crate::http::Http,
    ) -> Result<Option<std::sync::Arc<dyn crate::activity::ActivityReader>>> {
        Ok(Some(crate::activity::native_reader(self)))
    }

    async fn bootstrap(&self) {
        self.inner.bootstrap().await;
    }
    async fn recent_transactions(
        &self,
        wallet: &str,
        limit: usize,
    ) -> Result<Vec<crate::activity::Transaction>> {
        self.recent_activity(wallet, limit).await
    }
    async fn head(&self) -> Result<u64> {
        self.inner.head().await
    }
    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult> {
        self.inner.read_sources(cursor).await
    }
}
