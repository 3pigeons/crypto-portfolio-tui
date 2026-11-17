//! Adapter contract and the settings needed to run one independent worker.
use crate::model::SourceSnapshot;
use anyhow::Result;
use async_trait::async_trait;
use std::{sync::Arc, time::Duration};

pub type SourceResult = (String, Result<SourceSnapshot>);

#[async_trait]
pub trait ChainAdapter: Send + Sync {
    /// Configured addresses are available before the first network response.
    fn wallet_addresses(&self) -> Vec<String> {
        Vec::new()
    }
    /// Restrict discovery and reads before making requests. The worker retains
    /// this reader across visits; endpoint budgets and metadata remain shared.
    fn for_wallet(&self, _wallet: &str) -> Option<Arc<dyn ChainAdapter>> {
        None
    }

    /// Register optional history support without making network requests.
    /// The owning chain selects its native or indexed reader and settings.
    fn activity_reader(
        self: Arc<Self>,
        _config: &crate::config::ActivityConfig,
        _http: crate::http::Http,
    ) -> Result<Option<Arc<dyn crate::activity::ActivityReader>>> {
        Ok(None)
    }
    /// One-time session work may overlap head polling and recurring refreshes.
    async fn bootstrap(&self) {}
    async fn recent_transactions(
        &self,
        _wallet: &str,
        _limit: usize,
    ) -> Result<Vec<crate::activity::Transaction>> {
        anyhow::bail!("Recent activity is not supported on this chain")
    }
    async fn transaction_details(
        &self,
        _wallet: &str,
        _signature: &str,
    ) -> Result<crate::activity::Transaction> {
        anyhow::bail!("Transaction details are not supported on this chain")
    }
    async fn head(&self) -> Result<u64>;
    /// Optional live cursor feed for one active chain worker. Publish `None`
    /// during disconnection to resume polling. Dropping this future cancels it.
    async fn follow_heads(
        &self,
        _latest: tokio::sync::watch::Sender<Option<u64>>,
        _timeout: Duration,
    ) {
    }
    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult>;
}

pub struct ChainRuntime {
    pub id: String,
    pub refresh_every: u64,
    pub poll_interval: Duration,
    pub adapter: Arc<dyn ChainAdapter>,
    pub collection: crate::config::CollectionConfig,
}
