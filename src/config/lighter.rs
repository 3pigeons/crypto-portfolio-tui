//! Public Lighter account reads use a wall-clock cadence, not invented block pins.
use super::{Wallet, valid_ethereum_address, validate_http_url, validate_wallets};
use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LighterConfig {
    #[serde(default = "api_url")]
    pub api_url: String,
    #[serde(default = "refresh_seconds")]
    pub refresh_every_seconds: u64,
    #[serde(default = "poll_ms")]
    pub poll_interval_ms: u64,
    #[serde(default = "concurrency")]
    pub max_in_flight: usize,
    #[serde(default = "max_accounts")]
    pub max_accounts_per_wallet: usize,
    pub wallets: Vec<Wallet>,
}

fn api_url() -> String {
    "https://mainnet.zklighter.elliot.ai".into()
}
fn refresh_seconds() -> u64 {
    30
}
fn poll_ms() -> u64 {
    1000
}
fn concurrency() -> usize {
    4
}

fn max_accounts() -> usize {
    100
}

impl LighterConfig {
    pub fn validate(&self) -> Result<()> {
        validate_http_url(&self.api_url)?;
        ensure!(
            (1..=86400).contains(&self.refresh_every_seconds),
            "Lighter refresh_every_seconds must be between 1 and 86400"
        );
        ensure!(
            self.poll_interval_ms >= 1000,
            "Lighter poll_interval_ms must be at least 1000"
        );
        ensure!(
            (1..=16).contains(&self.max_in_flight),
            "Lighter max_in_flight must be between 1 and 16"
        );

        ensure!(
            (1..=1000).contains(&self.max_accounts_per_wallet),
            "Lighter max_accounts_per_wallet must be between 1 and 1000"
        );
        validate_wallets("lighter", &self.wallets, valid_ethereum_address, "Lighter")
    }
}

pub fn valid_lighter_token(value: &str) -> bool {
    value
        .strip_prefix("lighter:")
        .is_some_and(|s| s.parse::<u16>().is_ok_and(|id| id.to_string() == s))
}
