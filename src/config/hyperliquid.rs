//! HyperCore account coverage, API transport and refresh settings.
use super::{
    Wallet, default_poll, default_refresh_every, enabled, valid_ethereum_address,
    validate_http_url, validate_wallets,
};
use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HyperliquidConfig {
    #[serde(default = "hyperliquid_api")]
    pub api_url: String,
    /// Read-only Core account history; independent of the HyperEVM cadence RPC.
    #[serde(default = "hyperliquid_explorer")]
    pub explorer_url: String,
    /// Used only for the Core block-number precompile and chain identity.
    #[serde(default = "hyperliquid_rpc")]
    pub rpc_url: String,
    pub rpc_url_env: Option<String>,
    #[serde(default = "default_refresh_every")]
    pub refresh_every_blocks: u64,
    #[serde(default = "default_poll")]
    pub poll_interval_ms: u64,
    #[serde(default = "enabled")]
    pub perpetuals: bool,
    #[serde(default = "enabled")]
    pub vaults: bool,
    #[serde(default = "enabled")]
    pub staking: bool,
    /// None discovers all venues; an explicit list limits coverage.
    pub perp_dexes: Option<Vec<String>>,
    #[serde(default = "hyperliquid_concurrency")]
    pub max_in_flight: usize,
    /// Validate provider state timestamps at receipt, independently of loading time.
    #[serde(default = "hyperliquid_state_age")]
    pub max_state_age_seconds: u64,
    pub wallets: Vec<Wallet>,
}

fn hyperliquid_api() -> String {
    "https://api.hyperliquid.xyz".into()
}
fn hyperliquid_explorer() -> String {
    "https://rpc.hyperliquid.xyz/explorer".into()
}
fn hyperliquid_rpc() -> String {
    "https://rpc.hyperliquid.xyz/evm".into()
}
fn hyperliquid_concurrency() -> usize {
    4
}
fn hyperliquid_state_age() -> u64 {
    30
}

impl HyperliquidConfig {
    pub fn validate(&self) -> Result<()> {
        validate_http_url(&self.api_url)?;
        validate_http_url(&self.explorer_url)?;
        validate_http_url(&self.rpc_url)?;
        ensure!(
            self.refresh_every_blocks > 0,
            "refresh_every_blocks must be positive"
        );
        ensure!(
            self.poll_interval_ms >= 1000,
            "Hyperliquid poll_interval_ms must be at least 1000"
        );
        ensure!(
            (1..=16).contains(&self.max_in_flight),
            "Hyperliquid max_in_flight must be between 1 and 16"
        );
        ensure!(
            (1..=300).contains(&self.max_state_age_seconds),
            "Hyperliquid max_state_age_seconds must be between 1 and 300"
        );

        if let Some(dexes) = &self.perp_dexes {
            ensure!(
                !dexes.is_empty() && dexes.len() <= 256,
                "Hyperliquid perp_dexes must contain 1 to 256 venues"
            );
            let mut seen = std::collections::BTreeSet::new();
            for dex in dexes {
                ensure!(
                    dex.len() <= 32 && dex.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                    "Invalid Hyperliquid perp DEX name"
                );
                ensure!(seen.insert(dex), "Duplicate Hyperliquid perp DEX");
            }
        }
        validate_wallets(
            "hyperliquid",
            &self.wallets,
            valid_ethereum_address,
            "Hyperliquid",
        )
    }
}

pub fn valid_hyperliquid_token(value: &str) -> bool {
    value
        .strip_prefix("0x")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}
