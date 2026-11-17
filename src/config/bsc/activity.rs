//! Chain-specific indexed activity settings; independent of portfolio RPCs.
use crate::config::validate_api_base;
use anyhow::{Result, ensure};
use serde::Deserialize;

/// BSC direct transaction history using the documented shared development key.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BinplorerConfig {
    pub enabled: bool,
    pub api_url: String,
    pub timeout_seconds: u64,
}
impl Default for BinplorerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            api_url: "https://api.binplorer.com".into(),
            timeout_seconds: 30,
        }
    }
}

impl BinplorerConfig {
    pub fn validate(&self) -> Result<()> {
        validate_api_base(&self.api_url)?;
        ensure!(
            (5..=120).contains(&self.timeout_seconds),
            "Binplorer timeout_seconds must be between 5 and 120"
        );
        Ok(())
    }
}
