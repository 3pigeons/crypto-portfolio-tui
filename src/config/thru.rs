//! Thru betanet has a native account model and never supplies USD quotes.
use super::{Wallet, validate_http_url, validate_wallets};
use crate::chains::thru::addresses;
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThruNetwork {
    #[default]
    Betanet,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThruConfig {
    #[serde(default)]
    pub network: ThruNetwork,
    #[serde(default = "rpc_url")]
    pub rpc_url: String,
    pub rpc_url_env: Option<String>,
    #[serde(default = "refresh_slots")]
    pub refresh_every_slots: u64,
    #[serde(default = "poll_ms")]
    pub poll_interval_ms: u64,
    #[serde(default = "batch_size")]
    pub account_batch_size: usize,
    #[serde(default)]
    pub tokens: ThruTokenConfig,
    #[serde(default)]
    pub protocols: ThruProtocolConfig,
    pub wallets: Vec<Wallet>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThruProtocolConfig {
    pub clob: bool,
    pub amm: bool,
    /// Optional current account catalog; public endpoints may restrict it.
    pub discover_markets: bool,
    pub clob_markets: Vec<String>,
    pub amm_pools: Vec<String>,
    /// Bound the session program-account inventory, independently of wallets.
    pub max_accounts: usize,
}
impl Default for ThruProtocolConfig {
    fn default() -> Self {
        Self {
            clob: true,
            amm: true,
            discover_markets: false,
            // The 2026-11-18 betanet reset removed the old market inventory.
            clob_markets: Vec::new(),
            amm_pools: Vec::new(),
            max_accounts: 256,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThruTokenConfig {
    /// Load mint identities from the canonical Token Program once per session.
    pub discover_mints: bool,
    pub max_mints: usize,
    /// Explicitly tracked mints, including canonical seed-zero account derivation.
    pub extra: Vec<String>,
    /// Custom-seed token accounts. Their embedded wallet owner is rechecked at S.
    pub accounts: Vec<String>,
}
impl Default for ThruTokenConfig {
    fn default() -> Self {
        Self {
            discover_mints: false,
            max_mints: 5000,
            extra: Vec::new(),
            accounts: Vec::new(),
        }
    }
}
fn rpc_url() -> String {
    "https://rpc.betanet.thru.org".into()
}
fn refresh_slots() -> u64 {
    100
}
fn poll_ms() -> u64 {
    2000
}
fn batch_size() -> usize {
    500
}
pub fn valid_thru_address(value: &str) -> bool {
    addresses::decode(value).is_ok()
}
impl ThruConfig {
    pub fn validate(&self) -> Result<()> {
        validate_http_url(&self.rpc_url)?;
        ensure!(
            self.refresh_every_slots > 0,
            "refresh_every_slots must be positive"
        );
        ensure!(
            self.poll_interval_ms >= 100,
            "poll_interval_ms must be at least 100"
        );
        // Every batch additionally carries the canonical program as a sentinel.
        ensure!(
            (1..=999).contains(&self.account_batch_size),
            "account_batch_size must be between 1 and 999"
        );
        ensure!(
            (1..=10000).contains(&self.tokens.max_mints),
            "max_mints must be between 1 and 10000"
        );
        ensure!(
            (1..=1024).contains(&self.protocols.max_accounts),
            "Thru protocol max_accounts must be between 1 and 1024"
        );
        let mut protocol_count = 0;
        for (name, enabled, values) in [
            (
                "clob_markets",
                self.protocols.clob,
                &self.protocols.clob_markets,
            ),
            ("amm_pools", self.protocols.amm, &self.protocols.amm_pools),
        ] {
            let mut seen = BTreeSet::new();
            for value in values {
                ensure!(
                    valid_thru_address(value),
                    "Invalid Thru protocol {name} address"
                );
                ensure!(seen.insert(value), "Duplicate Thru protocol {name} address");
            }
            if enabled {
                protocol_count += values.len();
            }
        }
        ensure!(
            protocol_count <= self.protocols.max_accounts,
            "Configured Thru protocol inventory exceeds max_accounts"
        );
        for (name, values) in [
            ("extra", &self.tokens.extra),
            ("accounts", &self.tokens.accounts),
        ] {
            ensure!(
                values.len() <= self.tokens.max_mints,
                "Too many Thru token {name}"
            );
            let mut seen = BTreeSet::new();
            for value in values {
                ensure!(
                    valid_thru_address(value),
                    "Invalid Thru token {name} address"
                );
                ensure!(seen.insert(value), "Duplicate Thru token {name} address");
            }
        }
        validate_wallets("thru", &self.wallets, valid_thru_address, "Thru betanet")
    }
}
