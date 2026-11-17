//! Shared EVM portfolio engine: network-scoped discovery and one canonical
//! block's quantities, with separate reference prices and atomic publication.
pub mod abi;
mod bootstrap;
pub mod network;
pub mod prices;
pub mod protocols;
pub(in crate::chains) mod reconciliation;
mod refresh;
pub(in crate::chains) mod rpc;
mod scope;
mod valuation;

use crate::{
    config::{EvmConfig, TokenFilter},
    http::Http,
    tracker::{ChainAdapter, SourceResult},
};
use anyhow::Result;
use async_trait::async_trait;
pub(crate) use bootstrap::RegistryDownloads;
use network::Network;
use std::sync::{Arc, atomic::AtomicBool};

#[derive(Clone)]
pub struct Evm {
    network: Network,
    pub config: EvmConfig,
    pub filter: TokenFilter,
    http: Http,
    bootstrap_state: Arc<bootstrap::BootstrapState>,
    registry_downloads: RegistryDownloads,
    discovery: Arc<tokio::sync::Mutex<reconciliation::SessionDiscovery>>,
    // Monad live reads and MIP-16 history share one queue per endpoint.
    rpc_queue: Option<crate::scheduling::Endpoint>,
    query_logs_supported: Arc<AtomicBool>,
    // Present only on a scoped EVM protocol reader clone. Requests still
    // use the original engine's serial, canonical Multicall transport.
    multicall_batch: Option<rpc::BatchedMulticalls>,
}

impl Evm {
    pub fn new(config: EvmConfig, filter: TokenFilter) -> Result<Self> {
        Self::for_network(config, filter, Network::Ethereum)
    }

    pub(crate) fn with_registry_downloads(mut self, downloads: RegistryDownloads) -> Self {
        self.registry_downloads = downloads;
        self
    }

    pub(super) fn for_network(
        mut config: EvmConfig,
        mut filter: TokenFilter,
        network: Network,
    ) -> Result<Self> {
        config.validate_for_chain(network.chain_id())?;
        if network != Network::Ethereum {
            let p = &config.protocols;
            anyhow::ensure!(
                !p.spark
                    && !p.maple
                    && !p.fluid
                    && !p.pendle
                    && !p.curve
                    && !p.convex
                    && p.uniswap_v2_pairs.is_empty(),
                "Unsupported {} protocol reader requested",
                network.name()
            );
        }
        anyhow::ensure!(
            !network.compound_markets().is_empty() || !config.protocols.compound_v3,
            "Compound III is not configured for this network"
        );
        anyhow::ensure!(
            network == Network::Monad || !(config.protocols.neverland || config.protocols.curvance),
            "Neverland and Curvance are only configured for Monad"
        );
        for wallet in &mut config.wallets {
            wallet.address.make_ascii_lowercase();
        }
        for address in filter
            .ignore
            .iter_mut()
            .chain(&mut filter.include)
            .chain(&mut filter.allow)
        {
            if crate::config::valid_ethereum_address(address) {
                address.make_ascii_lowercase();
            }
        }
        Ok(Self {
            multicall_batch: None,
            query_logs_supported: Arc::new(AtomicBool::new(network == Network::Monad)),
            rpc_queue: (network == Network::Monad).then(|| crate::scheduling::Endpoint::new(1)),
            network,
            config,
            filter,
            http: Http::new()?,
            registry_downloads: RegistryDownloads::new()?,
            bootstrap_state: Arc::new(bootstrap::BootstrapState::default()),
            discovery: Arc::new(tokio::sync::Mutex::new(
                reconciliation::SessionDiscovery::default(),
            )),
        })
    }
}

#[async_trait]
impl ChainAdapter for Evm {
    fn wallet_addresses(&self) -> Vec<String> {
        self.config
            .wallets
            .iter()
            .map(|wallet| wallet.address.clone())
            .collect()
    }
    fn for_wallet(&self, wallet: &str) -> Option<Arc<dyn ChainAdapter>> {
        self.wallet_reader(wallet)
    }

    async fn bootstrap(&self) {
        let _ = crate::scheduling::settle3(
            ("token registry", self.registry()),
            ("network identity", self.ensure_network()),
            ("protocol catalogs", self.read_protocol_catalogs()),
        )
        .await;
    }
    async fn head(&self) -> Result<u64> {
        self.ensure_network().await?;
        rpc::quantity(&self.rpc("eth_blockNumber", serde_json::json!([])).await?)
    }
    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult> {
        match self.refresh_snapshot(cursor).await {
            Ok(sources) => sources
                .into_iter()
                .map(|source| {
                    (
                        format!(
                            "{}/{}/{}",
                            self.network.slug(),
                            source.wallet,
                            source.source
                        ),
                        Ok(source),
                    )
                })
                .collect(),
            Err(error) => vec![(format!("{}/snapshot", self.network.slug()), Err(error))],
        }
    }
}
