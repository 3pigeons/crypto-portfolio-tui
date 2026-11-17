//! Bitcoin mainnet addresses and latest Esplora balance summaries.
use super::{Wallet, prices::ReferencePriceConfig, validate_http_url};
use anyhow::{Context, Result, ensure};
use bitcoin::{Address, Network, address::NetworkUnchecked};
use rust_decimal::Decimal;
use serde::Deserialize;
use std::{collections::BTreeSet, str::FromStr};

pub const NATIVE_BTC: &str = "bitcoin:btc";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BitcoinConfig {
    #[serde(default = "api_url")]
    pub api_url: String,
    pub api_url_env: Option<String>,
    #[serde(default = "refresh_seconds")]
    pub refresh_every_seconds: u64,
    #[serde(default = "poll_ms")]
    pub poll_interval_ms: u64,
    #[serde(default = "concurrency")]
    pub max_in_flight: usize,
    #[serde(default)]
    pub prices: ReferencePriceConfig,
    pub wallets: Vec<Wallet>,
}

fn api_url() -> String {
    "https://blockstream.info/api".into()
}
fn refresh_seconds() -> u64 {
    60
}
fn poll_ms() -> u64 {
    1000
}
fn concurrency() -> usize {
    4
}

pub fn canonical_address(value: &str) -> Result<String> {
    Ok(Address::<NetworkUnchecked>::from_str(value)
        .context("Invalid Bitcoin address")?
        .require_network(Network::Bitcoin)
        .context("Bitcoin address must belong to mainnet")?
        .to_string())
}

impl BitcoinConfig {
    pub fn validate(&self) -> Result<()> {
        validate_http_url(&self.api_url)?;
        validate_http_url(&self.prices.api_url)?;
        ensure!(
            (1..=86400).contains(&self.refresh_every_seconds),
            "Bitcoin refresh_every_seconds must be between 1 and 86400"
        );
        ensure!(
            self.poll_interval_ms >= 1000,
            "Bitcoin poll_interval_ms must be at least 1000"
        );
        ensure!(
            (1..=32).contains(&self.max_in_flight),
            "Bitcoin max_in_flight must be between 1 and 32"
        );
        ensure!(
            self.prices.max_price_age_seconds > 0,
            "Bitcoin max_price_age_seconds must be positive"
        );
        ensure!(
            self.prices.min_confidence > Decimal::ZERO
                && self.prices.min_confidence <= Decimal::ONE,
            "Bitcoin min_confidence must be greater than 0 and at most 1"
        );
        ensure!(
            !self.wallets.is_empty(),
            "Configure at least one wallet for bitcoin"
        );
        let mut seen = BTreeSet::new();
        for wallet in &self.wallets {
            ensure!(
                !wallet.label.trim().is_empty(),
                "Wallet label cannot be empty"
            );
            let address = canonical_address(&wallet.address)
                .with_context(|| format!("Invalid Bitcoin wallet address for {}", wallet.label))?;
            ensure!(
                seen.insert(address),
                "Duplicate wallet address for {}",
                wallet.label
            );
        }
        Ok(())
    }
}
