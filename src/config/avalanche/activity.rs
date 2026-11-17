//! Chain-specific indexed activity settings; independent of portfolio RPCs.
use crate::config::validate_api_base;
use anyhow::{Result, ensure};
use serde::Deserialize;

/// Avalanche C-Chain indexed wallet history; public access needs no API key.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GlacierConfig {
    pub enabled: bool,
    pub api_url: String,
    pub max_pages: usize,
    pub timeout_seconds: u64,
}
impl Default for GlacierConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            api_url: "https://glacier-api.avax.network".into(),
            max_pages: 16,
            timeout_seconds: 30,
        }
    }
}

impl GlacierConfig {
    pub fn validate(&self) -> Result<()> {
        validate_api_base(&self.api_url)?;
        ensure!(
            (1..=64).contains(&self.max_pages),
            "Glacier max_pages must be between 1 and 64"
        );
        ensure!(
            (5..=120).contains(&self.timeout_seconds),
            "Glacier timeout_seconds must be between 5 and 120"
        );
        Ok(())
    }
}
