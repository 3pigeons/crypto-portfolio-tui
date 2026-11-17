//! Chain-specific indexed activity settings; independent of portfolio RPCs.
use crate::config::validate_api_base;
use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BlockscoutConfig {
    pub enabled: bool,
    /// Full API v2 base, including the chain ID for the universal API.
    pub api_url: Option<String>,
    pub api_key_env: Option<String>,
    pub max_pages: usize,
    pub timeout_seconds: u64,
}
impl Default for BlockscoutConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            api_url: None,
            api_key_env: Some("BLOCKSCOUT_API_KEY".into()),
            max_pages: 16,
            timeout_seconds: 30,
        }
    }
}
impl BlockscoutConfig {
    pub fn validate(&self) -> Result<()> {
        if let Some(url) = &self.api_url {
            validate_api_base(url)?;
        }
        ensure!(
            (1..=64).contains(&self.max_pages),
            "Blockscout max_pages must be between 1 and 64"
        );
        ensure!(
            (5..=120).contains(&self.timeout_seconds),
            "Blockscout timeout_seconds must be between 5 and 120"
        );
        if let Some(name) = &self.api_key_env {
            ensure!(
                !name.is_empty()
                    && name.len() <= 128
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "Invalid Blockscout API key environment variable name"
            );
        }
        Ok(())
    }
}
