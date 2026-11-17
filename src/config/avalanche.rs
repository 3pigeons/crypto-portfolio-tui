//! Avalanche mainnet defaults and explicitly supported protocol coverage.
mod activity;
use super::{EvmConfig, EvmPriceConfig, EvmProtocolConfig, EvmTokenConfig, Wallet};
pub use activity::GlacierConfig;
use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AvalancheConfig {
    #[serde(default = "rpc_url")]
    pub rpc_url: String,
    pub rpc_url_env: Option<String>,
    #[serde(default = "refresh_blocks")]
    pub refresh_every_blocks: u64,
    #[serde(default = "poll_ms")]
    pub poll_interval_ms: u64,
    #[serde(default = "batch_size")]
    pub multicall_batch_size: usize,
    #[serde(default)]
    pub tokens: EvmTokenConfig,
    #[serde(default)]
    pub prices: EvmPriceConfig,
    #[serde(default)]
    pub protocols: AvalancheProtocolConfig,
    pub wallets: Vec<Wallet>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AvalancheProtocolConfig {
    pub gmx: bool,
    pub gmx_oracle_url: String,
    pub aave: bool,
    pub aave_markets: Vec<String>,
    pub uniswap_v3: bool,
    pub uniswap_v4: bool,
    pub uniswap_v4_indexer_url: Option<String>,
    /// Optional wallet -> NFT IDs, used only as current-ownership discovery hints.
    pub uniswap_v4_nft_ids: std::collections::BTreeMap<String, Vec<String>>,
    pub max_positions_per_wallet: usize,
}

impl Default for AvalancheProtocolConfig {
    fn default() -> Self {
        Self {
            gmx: true,
            gmx_oracle_url: "https://avalanche-api-fallback.gmxinfra.io".into(),
            aave: true,
            aave_markets: vec!["v3-core".into(), "v2-core".into()],
            uniswap_v3: true,
            uniswap_v4: true,
            uniswap_v4_indexer_url: Some(
                "https://api.routescan.io/v2/network/mainnet/evm/43114".into(),
            ),
            uniswap_v4_nft_ids: Default::default(),
            max_positions_per_wallet: 1000,
        }
    }
}

fn rpc_url() -> String {
    "https://api.avax.network/ext/bc/C/rpc".into()
}
fn refresh_blocks() -> u64 {
    100
}
fn poll_ms() -> u64 {
    2000
}
fn batch_size() -> usize {
    150
}

impl AvalancheConfig {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.protocols
                .aave_markets
                .iter()
                .all(|id| ["v3-core", "v2-core"].contains(&id.as_str())),
            "Unsupported Avalanche Aave market"
        );
        self.evm_config().validate_for_chain(43114)
    }

    pub(crate) fn evm_config(&self) -> EvmConfig {
        EvmConfig {
            rpc_url: self.rpc_url.clone(),
            rpc_url_env: self.rpc_url_env.clone(),
            refresh_every_blocks: self.refresh_every_blocks,
            poll_interval_ms: self.poll_interval_ms,
            multicall_batch_size: self.multicall_batch_size,
            tokens: self.tokens.clone(),
            prices: self.prices.clone(),
            wallets: self.wallets.clone(),
            protocols: Box::new(EvmProtocolConfig {
                gmx: self.protocols.gmx,
                gmx_oracle_url: self.protocols.gmx_oracle_url.clone(),
                aave: self.protocols.aave,
                aave_markets: self.protocols.aave_markets.clone(),
                compound_v3: false,
                compound_markets: Vec::new(),
                morpho: false,
                uniswap_v3: self.protocols.uniswap_v3,
                uniswap_v4: self.protocols.uniswap_v4,
                uniswap_v4_indexer_url: self.protocols.uniswap_v4_indexer_url.clone(),
                uniswap_v4_nft_ids: self.protocols.uniswap_v4_nft_ids.clone(),
                max_positions_per_wallet: self.protocols.max_positions_per_wallet,
                spark: false,
                maple: false,
                fluid: false,
                pendle: false,
                curve: false,
                convex: false,
                uniswap_v2_pairs: Vec::new(),
                ..EvmProtocolConfig::default()
            }),
        }
    }
}
