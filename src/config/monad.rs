//! Monad mainnet defaults and explicitly supported protocol coverage.
use super::{EvmConfig, EvmPriceConfig, EvmProtocolConfig, EvmTokenConfig, Wallet};
use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonadConfig {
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
    pub tokens: MonadTokenConfig,
    #[serde(default)]
    pub prices: EvmPriceConfig,
    #[serde(default)]
    pub protocols: MonadProtocolConfig,
    pub wallets: Vec<Wallet>,
    #[serde(default)]
    pub activity: MonadActivityConfig,
}

/// MIP-16 history queries can use a separate query-enabled endpoint.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MonadActivityConfig {
    pub rpc_url: Option<String>,
    pub rpc_url_env: Option<String>,
    pub max_pages: usize,
    pub timeout_seconds: u64,
}
impl Default for MonadActivityConfig {
    fn default() -> Self {
        Self {
            rpc_url: None,
            rpc_url_env: None,
            max_pages: 8,
            timeout_seconds: 30,
        }
    }
}

/// Identity list only; a zero-address MON entry is read as native currency.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MonadTokenConfig {
    pub registry_url: String,
    pub extra: Vec<String>,
}
impl Default for MonadTokenConfig {
    fn default() -> Self {
        token_defaults()
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MonadProtocolConfig {
    /// Current MON delegations and rewards; withdrawal coverage remains partial.
    pub staking: bool,
    pub aave: bool,
    /// Main and isolated lending markets, plus static nToken wrappers.
    pub neverland: bool,
    /// Canonical lending markets and the published High Yield AUSD optimizer.
    pub curvance: bool,
    pub morpho: bool,
    pub morpho_api_url: String,
    pub uniswap_v3: bool,
    pub uniswap_v4: bool,
    pub uniswap_v4_indexer_url: Option<String>,
    /// Optional wallet -> NFT IDs, used only as current-ownership discovery hints.
    pub uniswap_v4_nft_ids: std::collections::BTreeMap<String, Vec<String>>,
    pub max_positions_per_wallet: usize,
}

impl Default for MonadProtocolConfig {
    fn default() -> Self {
        Self {
            staking: true,
            aave: true,
            neverland: true,
            curvance: true,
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
    "https://rpc2.monad.xyz".into()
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

fn token_defaults() -> MonadTokenConfig {
    MonadTokenConfig {
        registry_url:
            "https://raw.githubusercontent.com/monad-crypto/token-list/main/tokenlist-mainnet.json"
                .into(),
        extra: Vec::new(),
    }
}

impl MonadConfig {
    pub fn validate(&self) -> Result<()> {
        if let Some(url) = &self.activity.rpc_url {
            super::validate_http_url(url)?;
        }
        ensure!(
            (2..=128).contains(&self.activity.max_pages),
            "monad.activity.max_pages must be between 2 and 128"
        );
        ensure!(
            (5..=120).contains(&self.activity.timeout_seconds),
            "monad.activity.timeout_seconds must be between 5 and 120"
        );
        self.evm_config().validate_for_chain(143)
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
                monad_staking: self.protocols.staking,
                aave: self.protocols.aave,
                neverland: self.protocols.neverland,
                curvance: self.protocols.curvance,
                aave_markets: vec!["v3-core".into()],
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
