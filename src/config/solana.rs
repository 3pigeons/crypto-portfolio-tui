//! Solana transport, protocol, pricing and refresh settings.
use super::{
    Wallet, default_poll, default_refresh_every, enabled, validate_http_url, validate_wallets,
};
use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainConfig {
    #[serde(default = "default_rpc_url")]
    pub rpc_url: String,
    pub rpc_url_env: Option<String>,
    #[serde(default)]
    pub rpc: RpcConfig,
    #[serde(default = "default_refresh_every")]
    pub refresh_every_slots: u64,
    #[serde(default = "default_poll")]
    pub poll_interval_ms: u64,
    #[serde(default = "default_commitment")]
    pub commitment: String,
    #[serde(default = "enabled")]
    pub kamino: bool,
    #[serde(default = "enabled")]
    pub native_stake: bool,
    #[serde(default = "enabled")]
    pub jup_staking: bool,
    #[serde(default)]
    pub liquidity: LiquidityConfig,
    #[serde(default)]
    pub lending: LendingConfig,
    #[serde(default)]
    pub jupiter: JupiterConfig,
    pub wallets: Vec<Wallet>,
}

/// Shared by all discovery branches and retries for one chain adapter.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RpcConfig {
    pub max_in_flight: usize,
}
impl Default for RpcConfig {
    fn default() -> Self {
        Self { max_in_flight: 32 }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JupiterConfig {
    pub api_key_env: String,
    pub max_price_age_slots: u64,
    pub nav_fallback: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LendingConfig {
    pub juplend: bool,
    pub project0: bool,
    pub save: bool,
}
impl Default for LendingConfig {
    fn default() -> Self {
        Self {
            juplend: true,
            project0: true,
            save: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LiquidityConfig {
    pub enabled: bool,
    pub pumpswap: bool,
    pub orca: bool,
    pub meteora: bool,
    pub raydium: bool,
    pub kamino: bool,
}

impl Default for LiquidityConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            pumpswap: true,
            orca: true,
            meteora: true,
            raydium: true,
            kamino: true,
        }
    }
}

impl Default for JupiterConfig {
    fn default() -> Self {
        Self {
            api_key_env: "JUPITER_API_KEY".into(),
            max_price_age_slots: 3_000,
            nav_fallback: true,
        }
    }
}

fn default_commitment() -> String {
    "confirmed".into()
}
fn default_rpc_url() -> String {
    "https://api.mainnet-beta.solana.com".into()
}

pub fn valid_address(address: &str) -> bool {
    bs58::decode(address)
        .into_vec()
        .is_ok_and(|v| v.len() == 32)
}

impl ChainConfig {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.rpc.max_in_flight > 0 && self.rpc.max_in_flight <= 1024,
            "RPC max_in_flight must be between 1 and 1024"
        );
        ensure!(
            self.refresh_every_slots > 0,
            "refresh_every_slots must be positive"
        );
        ensure!(
            self.poll_interval_ms >= 100,
            "poll_interval_ms must be at least 100"
        );
        ensure!(
            self.jupiter.max_price_age_slots > 0,
            "max_price_age_slots must be positive"
        );
        ensure!(
            !self.jupiter.api_key_env.is_empty(),
            "Jupiter api_key_env cannot be empty"
        );
        ensure!(
            ["confirmed", "finalized"].contains(&self.commitment.as_str()),
            "commitment must be confirmed or finalized"
        );
        validate_http_url(&self.rpc_url)?;
        validate_wallets("solana", &self.wallets, valid_address, "Solana")?;

        Ok(())
    }
}
