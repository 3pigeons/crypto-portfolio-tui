//! Read-only Thru betanet adapter. Identities bootstrap once; quantities refresh
//! at an explicit common slot. Betanet holdings never receive USD valuations.
mod accounts;
mod activity;
pub mod addresses;
mod bootstrap;
mod proto;
mod protocols;
mod refresh;
mod rpc;
mod stream;

use crate::{
    config::{ThruConfig, TokenFilter},
    http::Http,
    model::SourceSnapshot,
    tracker::{ChainAdapter, SourceResult},
};
use anyhow::Result;
use async_trait::async_trait;
use std::sync::Arc;
use tokio::sync::OnceCell;

#[derive(Clone)]
pub struct Thru {
    config: ThruConfig,
    filter: TokenFilter,
    http: Http,
    rpc_schedule: crate::scheduling::Endpoint,
    network: Arc<OnceCell<()>>,
    registry: Arc<OnceCell<bootstrap::Registry>>,
    protocol_registry: Arc<OnceCell<protocols::discovery::Registry>>,
    account_sizes: Arc<std::sync::Mutex<std::collections::BTreeMap<String, usize>>>,
}
impl Thru {
    pub fn new(config: ThruConfig, filter: TokenFilter) -> Result<Self> {
        config.validate()?;
        let http = Http::new()?;
        let rpc_schedule = http.provider_policy(&config.rpc_url, "thru_rpc", || {
            crate::scheduling::Endpoint::with_lanes(1, ["rpc"])
        })?;
        Ok(Self {
            config,
            filter,
            http,
            rpc_schedule,
            network: Arc::default(),
            registry: Arc::default(),
            protocol_registry: Arc::default(),
            account_sizes: Arc::default(),
        })
    }
    /// Per-origin HTTP attempts by method, including retries, without URLs or
    /// wallet identities. Shared by independently created readers in this process.
    pub fn rpc_statistics(&self) -> std::collections::BTreeMap<&'static str, u64> {
        self.rpc_schedule.statistics()
    }
}
#[async_trait]
impl ChainAdapter for Thru {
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

    fn activity_reader(
        self: std::sync::Arc<Self>,
        _config: &crate::config::ActivityConfig,
        _http: crate::http::Http,
    ) -> Result<Option<std::sync::Arc<dyn crate::activity::ActivityReader>>> {
        Ok(Some(crate::activity::native_reader(self)))
    }

    async fn bootstrap(&self) {
        if self.ensure_network().await.is_ok() {
            self.token_registry().await;
        }
    }
    async fn recent_transactions(
        &self,
        wallet: &str,
        limit: usize,
    ) -> Result<Vec<crate::activity::Transaction>> {
        self.recent_activity(wallet, limit).await
    }
    async fn transaction_details(
        &self,
        wallet: &str,
        signature: &str,
    ) -> Result<crate::activity::Transaction> {
        self.activity_details(wallet, signature).await
    }
    async fn head(&self) -> Result<u64> {
        self.ensure_network().await?;
        let height: proto::Height = self.query("GetHeight", proto::Empty {}).await?;
        anyhow::ensure!(height.finalized > 0, "Thru has no finalized slot yet");
        Ok(height.finalized)
    }
    async fn follow_heads(
        &self,
        latest: tokio::sync::watch::Sender<Option<u64>>,
        timeout: std::time::Duration,
    ) {
        self.follow_finalized_heights(latest, timeout).await;
    }
    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult> {
        match self.refresh_snapshot(cursor).await {
            Ok(sources) => sources
                .into_iter()
                .map(|source: SourceSnapshot| {
                    (
                        format!("thru/{}/{}", source.wallet, source.source),
                        Ok(source),
                    )
                })
                .collect(),
            Err(error) => vec![("thru/snapshot".into(), Err(error))],
        }
    }
}
