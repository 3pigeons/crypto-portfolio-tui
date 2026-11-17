//! Robinhood mainnet defaults and explicitly supported protocol coverage.
use super::{EvmConfig, EvmPriceConfig, EvmProtocolConfig, EvmTokenConfig, Wallet};
use anyhow::Result;
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RobinhoodConfig {
    #[serde(default = "rpc_url")]
    pub rpc_url: String,
    pub rpc_url_env: Option<String>,
    #[serde(default = "refresh_blocks")]
    pub refresh_every_blocks: u64,
    #[serde(default = "poll_ms")]
    pub poll_interval_ms: u64,
    #[serde(default = "batch_size")]
    pub multicall_batch_size: usize,
    #[serde(default = "token_defaults")]
    pub tokens: RobinhoodTokenConfig,
    #[serde(default)]
    pub prices: EvmPriceConfig,
    #[serde(default)]
    pub protocols: RobinhoodProtocolConfig,
    pub wallets: Vec<Wallet>,
}

/// Canonical issuer identities only; quantities and prices refresh separately.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RobinhoodTokenConfig {
    pub registry_url: String,
    pub extra: Vec<String>,
}
impl Default for RobinhoodTokenConfig {
    fn default() -> Self {
        token_defaults()
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RobinhoodProtocolConfig {
    pub morpho: bool,
    pub morpho_api_url: String,
    pub uniswap_v3: bool,
    pub uniswap_v4: bool,
    pub uniswap_v4_indexer_url: Option<String>,
    /// Optional wallet -> NFT IDs, used only as current-ownership discovery hints.
    pub uniswap_v4_nft_ids: std::collections::BTreeMap<String, Vec<String>>,
    pub max_positions_per_wallet: usize,
}

impl Default for RobinhoodProtocolConfig {
    fn default() -> Self {
        Self {
            morpho: true,
            morpho_api_url: "https://api.morpho.org/graphql".into(),
            uniswap_v3: true,
            uniswap_v4: true,
            uniswap_v4_indexer_url: None,
            uniswap_v4_nft_ids: Default::default(),
            max_positions_per_wallet: 1000,
        }
    }
}

fn rpc_url() -> String {
    "https://rpc.mainnet.chain.robinhood.com".into()
}
fn refresh_blocks() -> u64 {
    500
}
fn poll_ms() -> u64 {
    2000
}
fn batch_size() -> usize {
    150
}

fn token_defaults() -> RobinhoodTokenConfig {
    RobinhoodTokenConfig {
        registry_url: "https://api.robinhood.com/rhj/assets".into(),
        extra: Vec::new(),
    }
}

impl RobinhoodConfig {
    pub fn validate(&self) -> Result<()> {
        self.evm_config().validate_for_chain(4663)
    }

    pub(crate) fn evm_config(&self) -> EvmConfig {
        EvmConfig {
            rpc_url: self.rpc_url.clone(),
            rpc_url_env: self.rpc_url_env.clone(),
            refresh_every_blocks: self.refresh_every_blocks,
            poll_interval_ms: self.poll_interval_ms,
            multicall_batch_size: self.multicall_batch_size,
            tokens: EvmTokenConfig {
                registry_url: self.tokens.registry_url.clone(),
                extra: self.tokens.extra.clone(),
            },
            prices: self.prices.clone(),
            wallets: self.wallets.clone(),
            protocols: Box::new(EvmProtocolConfig {
                aave: false,
                aave_markets: Vec::new(),
                compound_v3: false,
                compound_markets: Vec::new(),
                morpho: self.protocols.morpho,
                morpho_api_url: self.protocols.morpho_api_url.clone(),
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
