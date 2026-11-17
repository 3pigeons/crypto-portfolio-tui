//! Shared on-demand history settings and chain-specific reader options.
pub use super::{avalanche::GlacierConfig, bsc::BinplorerConfig, ethereum::BlockscoutConfig};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ActivityConfig {
    pub transactions_per_wallet: usize,
    pub blockscout: BTreeMap<String, BlockscoutConfig>,
    pub glacier: GlacierConfig,
    pub binplorer: BinplorerConfig,
}
impl Default for ActivityConfig {
    fn default() -> Self {
        Self {
            transactions_per_wallet: 10,
            blockscout: BTreeMap::new(),
            glacier: GlacierConfig::default(),
            binplorer: BinplorerConfig::default(),
        }
    }
}

impl ActivityConfig {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=500).contains(&self.transactions_per_wallet),
            "activity.transactions_per_wallet must be between 1 and 500"
        );
        self.glacier.validate()?;
        self.binplorer.validate()?;
        for (chain, settings) in &self.blockscout {
            ensure!(
                chain == "ethereum",
                "Blockscout activity is only supported for ethereum"
            );
            settings.validate()?;
        }
        Ok(())
    }
}
