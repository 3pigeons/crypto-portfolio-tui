//! Shared portfolio configuration, loading and validation.
pub mod activity;
pub mod arbitrum;
pub mod avalanche;
pub mod base;
pub mod bitcoin;
pub mod bsc;
mod collection;
pub mod ethereum;
pub mod evm;
mod file;
pub mod hyperliquid;
pub mod lighter;
pub mod monad;
mod prices;
pub mod robinhood;
pub mod solana;
pub mod thru;

pub use activity::{ActivityConfig, BinplorerConfig, BlockscoutConfig, GlacierConfig};
pub use arbitrum::{ArbitrumConfig, ArbitrumProtocolConfig};
pub use avalanche::{AvalancheConfig, AvalancheProtocolConfig};
pub use base::{BaseConfig, BaseProtocolConfig};
pub use bitcoin::BitcoinConfig;
pub use bsc::{BscConfig, BscProtocolConfig};
pub use collection::CollectionConfig;
pub use ethereum::{
    EthereumConfig, EthereumPriceConfig, EthereumProtocolConfig, EthereumTokenConfig,
    valid_ethereum_address,
};
pub use evm::{EvmConfig, EvmPriceConfig, EvmProtocolConfig, EvmTokenConfig};
pub use hyperliquid::{HyperliquidConfig, valid_hyperliquid_token};
pub use lighter::{LighterConfig, valid_lighter_token};
pub use monad::{MonadActivityConfig, MonadConfig, MonadProtocolConfig, MonadTokenConfig};
pub use prices::ReferencePriceConfig;
pub use robinhood::{RobinhoodConfig, RobinhoodProtocolConfig, RobinhoodTokenConfig};
pub use solana::{
    ChainConfig, JupiterConfig, LendingConfig, LiquidityConfig, RpcConfig, valid_address,
};
pub use thru::{ThruConfig, ThruNetwork, ThruProtocolConfig, ThruTokenConfig, valid_thru_address};

use anyhow::{Context, Result, bail, ensure};
use rust_decimal::Decimal;
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Debug)]
pub struct Config {
    pub chains: BTreeMap<String, ChainSettings>,
    pub tokens: TokenFilter,
    pub chart: ChartConfig,
    pub activity: ActivityConfig,
    pub collection: CollectionConfig,
}

#[derive(Clone, Debug)]
pub enum ChainSettings {
    Bitcoin(BitcoinConfig),
    Solana(ChainConfig),
    Ethereum(EthereumConfig),
    Base(BaseConfig),
    Arbitrum(ArbitrumConfig),
    Avalanche(AvalancheConfig),
    Bsc(BscConfig),
    Monad(MonadConfig),
    Robinhood(RobinhoodConfig),
    Hyperliquid(HyperliquidConfig),
    Lighter(LighterConfig),
    Thru(ThruConfig),
}

impl From<ChainConfig> for ChainSettings {
    fn from(config: ChainConfig) -> Self {
        Self::Solana(config)
    }
}

impl ChainSettings {
    pub fn wallets(&self) -> &[Wallet] {
        match self {
            Self::Bitcoin(c) => &c.wallets,
            Self::Solana(c) => &c.wallets,
            Self::Ethereum(c) => &c.wallets,
            Self::Base(c) => &c.wallets,
            Self::Arbitrum(c) => &c.wallets,
            Self::Avalanche(c) => &c.wallets,
            Self::Bsc(c) => &c.wallets,
            Self::Monad(c) => &c.wallets,
            Self::Robinhood(c) => &c.wallets,
            Self::Hyperliquid(c) => &c.wallets,
            Self::Lighter(c) => &c.wallets,
            Self::Thru(c) => &c.wallets,
        }
    }
    pub fn as_solana(&self) -> Option<&ChainConfig> {
        match self {
            Self::Solana(config) => Some(config),
            _ => None,
        }
    }
    pub fn as_solana_mut(&mut self) -> Option<&mut ChainConfig> {
        match self {
            Self::Solana(config) => Some(config),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChartConfig {
    pub others_below_percent: Decimal,
}

impl Default for ChartConfig {
    fn default() -> Self {
        Self {
            others_below_percent: Decimal::ONE,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wallet {
    pub label: String,
    pub address: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TokenFilter {
    pub min_display_usd: Decimal,
    pub ignore: Vec<String>,
    pub include: Vec<String>,
    pub allow: Vec<String>,
}

impl Default for TokenFilter {
    fn default() -> Self {
        Self {
            min_display_usd: Decimal::ONE,
            ignore: vec![],
            include: vec![],
            allow: vec![],
        }
    }
}

fn default_refresh_every() -> u64 {
    100
}
fn default_poll() -> u64 {
    1000
}
fn enabled() -> bool {
    true
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| {
            format!(
                "Read {} (copy portfolio.example.toml to get started)",
                path.display()
            )
        })?;
        let mut config: Self = toml::from_str(&text).context("Invalid portfolio configuration")?;
        for settings in config.chains.values_mut() {
            let (rpc_url, rpc_url_env) = match settings {
                ChainSettings::Bitcoin(c) => {
                    for wallet in &mut c.wallets {
                        wallet.address = bitcoin::canonical_address(&wallet.address)?;
                    }
                    (&mut c.api_url, &c.api_url_env)
                }
                ChainSettings::Lighter(c) => {
                    for wallet in &mut c.wallets {
                        wallet.address.make_ascii_lowercase();
                    }
                    continue;
                }
                ChainSettings::Solana(c) => (&mut c.rpc_url, &c.rpc_url_env),
                ChainSettings::Ethereum(c) => {
                    for wallet in &mut c.wallets {
                        wallet.address.make_ascii_lowercase();
                    }
                    (&mut c.rpc_url, &c.rpc_url_env)
                }
                ChainSettings::Avalanche(c) => {
                    for wallet in &mut c.wallets {
                        wallet.address.make_ascii_lowercase();
                    }
                    (&mut c.rpc_url, &c.rpc_url_env)
                }
                ChainSettings::Arbitrum(c) => {
                    for wallet in &mut c.wallets {
                        wallet.address.make_ascii_lowercase();
                    }
                    (&mut c.rpc_url, &c.rpc_url_env)
                }
                ChainSettings::Base(c) => {
                    for wallet in &mut c.wallets {
                        wallet.address.make_ascii_lowercase();
                    }
                    (&mut c.rpc_url, &c.rpc_url_env)
                }
                ChainSettings::Bsc(c) => {
                    for wallet in &mut c.wallets {
                        wallet.address.make_ascii_lowercase();
                    }
                    (&mut c.rpc_url, &c.rpc_url_env)
                }
                ChainSettings::Robinhood(c) => {
                    for wallet in &mut c.wallets {
                        wallet.address.make_ascii_lowercase();
                    }
                    (&mut c.rpc_url, &c.rpc_url_env)
                }
                ChainSettings::Monad(c) => {
                    if let Some(name) = &c.activity.rpc_url_env {
                        match std::env::var(name) {
                            Ok(url) => c.activity.rpc_url = Some(url),
                            Err(std::env::VarError::NotPresent) => {}
                            Err(_) => bail!("RPC environment variable {name} is not valid Unicode"),
                        }
                    }
                    for wallet in &mut c.wallets {
                        wallet.address.make_ascii_lowercase();
                    }
                    (&mut c.rpc_url, &c.rpc_url_env)
                }
                ChainSettings::Thru(c) => (&mut c.rpc_url, &c.rpc_url_env),
                ChainSettings::Hyperliquid(c) => {
                    for wallet in &mut c.wallets {
                        wallet.address.make_ascii_lowercase();
                    }
                    (&mut c.rpc_url, &c.rpc_url_env)
                }
            };
            if let Some(name) = rpc_url_env {
                match std::env::var(name) {
                    Ok(url) => *rpc_url = url,
                    Err(std::env::VarError::NotPresent) => {}
                    Err(_) => bail!("RPC environment variable {name} is not valid Unicode"),
                }
            }
        }
        for address in config
            .tokens
            .ignore
            .iter_mut()
            .chain(&mut config.tokens.include)
            .chain(&mut config.tokens.allow)
        {
            if valid_ethereum_address(address) || valid_hyperliquid_token(address) {
                address.make_ascii_lowercase();
            }
        }
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        self.collection.validate()?;
        self.activity.validate()?;
        ensure!(
            (Decimal::ZERO..=Decimal::from(100)).contains(&self.chart.others_below_percent),
            "others_below_percent must be between 0 and 100"
        );
        ensure!(!self.chains.is_empty(), "Configure at least one chain");
        for (name, settings) in &self.chains {
            match (name.as_str(), settings) {
                ("bitcoin", ChainSettings::Bitcoin(c)) => c.validate()?,
                ("solana", ChainSettings::Solana(c)) => c.validate()?,
                ("thru", ChainSettings::Thru(c)) => c.validate()?,
                ("ethereum", ChainSettings::Ethereum(c)) => c.validate()?,
                ("avalanche", ChainSettings::Avalanche(c)) => c.validate()?,
                ("arbitrum", ChainSettings::Arbitrum(c)) => c.validate()?,
                ("base", ChainSettings::Base(c)) => c.validate()?,
                ("bsc", ChainSettings::Bsc(c)) => c.validate()?,
                ("monad", ChainSettings::Monad(c)) => c.validate()?,
                ("robinhood", ChainSettings::Robinhood(c)) => c.validate()?,
                ("hyperliquid", ChainSettings::Hyperliquid(c)) => c.validate()?,
                ("lighter", ChainSettings::Lighter(c)) => c.validate()?,
                _ => bail!("Unsupported or mismatched chain settings for {name}"),
            }
        }
        ensure!(
            self.tokens.min_display_usd >= Decimal::ZERO,
            "min_display_usd must be nonnegative"
        );
        for mint in self
            .tokens
            .ignore
            .iter()
            .chain(&self.tokens.include)
            .chain(&self.tokens.allow)
        {
            ensure!(
                valid_address(mint)
                    || mint == bitcoin::NATIVE_BTC
                    || valid_ethereum_address(mint)
                    || valid_hyperliquid_token(mint)
                    || valid_lighter_token(mint)
                    || valid_thru_address(mint)
                    || mint == crate::chains::thru::addresses::NATIVE_THRU,
                "Invalid token address in filter: {mint}"
            );
        }
        Ok(())
    }
}

fn validate_http_url(value: &str) -> Result<()> {
    let url = reqwest::Url::parse(value).context("Invalid HTTP URL")?;
    ensure!(
        ["http", "https"].contains(&url.scheme()),
        "URL must use HTTP or HTTPS"
    );
    Ok(())
}

fn validate_wallets(
    chain: &str,
    wallets: &[Wallet],
    valid: fn(&str) -> bool,
    title: &str,
) -> Result<()> {
    ensure!(
        !wallets.is_empty(),
        "Configure at least one wallet for {chain}"
    );
    let mut seen = std::collections::HashSet::new();
    for wallet in wallets {
        ensure!(
            valid(&wallet.address),
            "Invalid {title} wallet address for {}",
            wallet.label
        );
        ensure!(
            !wallet.label.trim().is_empty(),
            "Wallet label cannot be empty"
        );
        let identity = if [
            "ethereum",
            "arbitrum",
            "avalanche",
            "base",
            "bsc",
            "monad",
            "robinhood",
            "hyperliquid",
            "lighter",
        ]
        .contains(&chain)
        {
            wallet.address.to_ascii_lowercase()
        } else {
            wallet.address.clone()
        };
        ensure!(
            seen.insert(identity),
            "Duplicate wallet address for {}",
            wallet.label
        );
    }
    Ok(())
}

fn validate_api_base(url: &str) -> Result<()> {
    validate_http_url(url)?;
    let parsed = reqwest::Url::parse(url)?;
    ensure!(
        parsed.query().is_none()
            && parsed.fragment().is_none()
            && parsed.username().is_empty()
            && parsed.password().is_none(),
        "Activity api_url must be a plain API base without embedded credentials"
    );
    Ok(())
}
