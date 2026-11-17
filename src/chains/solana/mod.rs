//! Solana adapter wiring and shared session state.
mod activity;
pub(crate) mod bootstrap;
pub(crate) mod discovery;
pub mod jupiter;
pub mod nav;
pub mod protocols;
mod refresh;
mod rpc;
mod snapshot;
mod valuation;
mod wallets;

use crate::{
    config::{ChainConfig, TokenFilter},
    http::Http,
    scheduling::Endpoint,
    tracker::{ChainAdapter, SourceResult},
};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use jupiter::Jupiter;
use std::sync::{Arc, atomic::AtomicBool};
pub use wallets::parse_token_accounts;

pub const SOL_MINT: &str = "So11111111111111111111111111111111111111112";
pub const TOKEN_PROGRAM: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";
pub const TOKEN_2022_PROGRAM: &str = "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb";
pub const KAMINO_API: &str = "https://api.kamino.finance";

#[derive(Clone)]
pub struct Solana {
    pub config: ChainConfig,
    pub filter: TokenFilter,
    pub http: Http,
    pub api_url: String,
    pub jupiter: Jupiter,
    pub(crate) snapshot_batches: Arc<AtomicBool>,
    rpc_schedule: Endpoint,
    bootstrap_state: Arc<bootstrap::BootstrapState>,
}

impl Solana {
    pub fn new(config: ChainConfig, filter: TokenFilter) -> Result<Self> {
        ensure!(
            config.rpc.max_in_flight > 0 && config.rpc.max_in_flight <= 1024,
            "RPC max_in_flight must be between 1 and 1024"
        );
        let jupiter = Jupiter::new(&config.jupiter)?;
        let rpc_schedule = Endpoint::with_lanes(config.rpc.max_in_flight, ["program_scan"]);
        Ok(Self {
            config,
            filter,
            http: Http::new()?,
            api_url: KAMINO_API.into(),
            jupiter,
            snapshot_batches: Arc::new(AtomicBool::new(true)),
            rpc_schedule,
            bootstrap_state: Arc::new(bootstrap::BootstrapState::default()),
        })
    }
}

#[async_trait]
impl ChainAdapter for Solana {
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
        Solana::bootstrap(self).await;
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
        self.slot().await
    }

    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult> {
        self.refresh_sources(cursor).await
    }
}
