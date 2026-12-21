//! Shared EVM transport, protocol settings, token policy and quote validation.
use super::{Wallet, validate_http_url, validate_wallets};
use anyhow::{Result, ensure};
use rust_decimal::Decimal;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const ETHEREUM_V4_INDEXER_URL: &str =
    "https://api.routescan.io/v2/network/mainnet/evm/1";
pub(crate) const ETHEREUM_LEGACY_V4_INDEXER_URL: &str = "https://eth.blockscout.com/api/v2";

pub(crate) const ETHEREUM_ROUTESCAN_API_URL: &str =
    "https://api.routescan.io/v2/network/mainnet/evm/1/etherscan/api";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvmConfig {
    #[serde(default = "ethereum_rpc_url")]
    pub rpc_url: String,
    pub rpc_url_env: Option<String>,
    #[serde(default = "ethereum_refresh")]
    pub refresh_every_blocks: u64,
    #[serde(default = "ethereum_poll")]
    pub poll_interval_ms: u64,
    #[serde(default = "ethereum_batch_size")]
    pub multicall_batch_size: usize,
    #[serde(default)]
    pub tokens: EvmTokenConfig,
    #[serde(default)]
    pub prices: EvmPriceConfig,
    #[serde(default)]
    pub protocols: Box<EvmProtocolConfig>,
    pub wallets: Vec<Wallet>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EvmProtocolConfig {
    pub monad_staking: bool,
    pub gmx: bool,
    pub gmx_oracle_url: String,
    pub morpho: bool,
    pub morpho_api_url: String,
    pub morpho_market_ids: BTreeMap<String, Vec<String>>,
    pub morpho_vault_addresses: BTreeMap<String, Vec<String>>,
    pub spark: bool,
    pub maple: bool,
    pub fluid: bool,
    pub pendle: bool,
    pub curve: bool,
    pub convex: bool,
    pub curve_api_url: String,
    pub pendle_api_url: String,
    pub curve_positions_api_url: String,
    pub convex_api_url: String,
    pub routescan_api_url: String,
    pub pendle_positions_api_url: String,
    pub aave: bool,
    pub neverland: bool,
    pub venus: bool,
    pub pancakeswap_v3: bool,
    pub curvance: bool,
    pub aave_markets: Vec<String>,
    pub uniswap_v3: bool,
    pub uniswap_v4: bool,
    pub uniswap_v4_indexer_url: Option<String>,
    /// Optional wallet -> NFT IDs, used only as current-ownership discovery hints.
    pub uniswap_v4_nft_ids: std::collections::BTreeMap<String, Vec<String>>,
    pub uniswap_v2_pairs: Vec<String>,
    pub compound_v3: bool,
    pub compound_markets: Vec<String>,
    pub max_positions_per_wallet: usize,
}

impl Default for EvmProtocolConfig {
    fn default() -> Self {
        Self {
            monad_staking: false,
            gmx: false,
            gmx_oracle_url: "https://arbitrum-api-fallback.gmxinfra.io".into(),
            morpho: true,
            morpho_api_url: "https://api.morpho.org/graphql".into(),
            morpho_market_ids: BTreeMap::new(),
            morpho_vault_addresses: BTreeMap::new(),
            spark: true,
            maple: true,
            fluid: true,
            pendle: true,
            curve: true,
            convex: true,
            curve_api_url: "https://api.curve.finance/v1/getPools/all/ethereum".into(),
            pendle_api_url: "https://api-v2.pendle.finance/core/v2/markets/all".into(),
            curve_positions_api_url: "https://prices.curve.finance/v1/liquidity/ethereum".into(),
            convex_api_url: "https://curve.convexfinance.com/api/curve/pools".into(),
            routescan_api_url: ETHEREUM_ROUTESCAN_API_URL.into(),
            pendle_positions_api_url:
                "https://api-v2.pendle.finance/core/v1/dashboard/positions/database".into(),
            aave: true,
            neverland: false,
            venus: false,
            pancakeswap_v3: false,
            curvance: false,
            aave_markets: vec![
                "v3-core".into(),
                "v3-lido".into(),
                "v3-etherfi".into(),
                "v2-core".into(),
            ],
            uniswap_v3: true,
            uniswap_v4: true,
            uniswap_v4_indexer_url: Some(ETHEREUM_V4_INDEXER_URL.into()),
            uniswap_v2_pairs: Vec::new(),
            compound_v3: true,
            compound_markets: vec!["usdc".into(), "weth".into(), "usdt".into()],
            uniswap_v4_nft_ids: Default::default(),
            max_positions_per_wallet: 1000,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EvmTokenConfig {
    pub registry_url: String,
    pub extra: Vec<String>,
}
impl Default for EvmTokenConfig {
    fn default() -> Self {
        Self {
            registry_url: "https://tokens.uniswap.org".into(),
            extra: Vec::new(),
        }
    }
}

pub use super::prices::ReferencePriceConfig as EvmPriceConfig;

fn ethereum_rpc_url() -> String {
    "https://ethereum-rpc.publicnode.com".into()
}
fn ethereum_refresh() -> u64 {
    5
}
fn ethereum_poll() -> u64 {
    5000
}
fn ethereum_batch_size() -> usize {
    150
}

pub fn valid_ethereum_address(address: &str) -> bool {
    address
        .strip_prefix("0x")
        .is_some_and(|hex| hex.len() == 40 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

impl EvmConfig {
    pub fn validate(&self) -> Result<()> {
        self.validate_for_chain(1)
    }

    pub fn validate_for_chain(&self, chain_id: u64) -> Result<()> {
        ensure!(
            [1, 8453, 143, 56, 4663, 42161, 43114].contains(&chain_id),
            "Unsupported EVM chain ID {chain_id}"
        );
        ensure!(
            chain_id == 143
                || !(self.protocols.neverland
                    || self.protocols.curvance
                    || self.protocols.monad_staking),
            "Neverland, Curvance and native staking are only configured for Monad"
        );
        ensure!(
            chain_id == 56 || !(self.protocols.venus || self.protocols.pancakeswap_v3),
            "Venus and PancakeSwap are only configured for BSC"
        );
        ensure!(
            [42161, 43114].contains(&chain_id) || !self.protocols.gmx,
            "GMX v2 pools are only configured for Arbitrum and Avalanche"
        );
        for url in [
            &self.protocols.gmx_oracle_url,
            &self.protocols.morpho_api_url,
            &self.protocols.curve_api_url,
            &self.protocols.pendle_api_url,
            &self.protocols.curve_positions_api_url,
            &self.protocols.convex_api_url,
            &self.protocols.routescan_api_url,
            &self.protocols.pendle_positions_api_url,
        ] {
            validate_http_url(url)?;
        }
        if let Some(url) = &self.protocols.uniswap_v4_indexer_url {
            validate_http_url(url)?;
        }
        ensure!(
            (1..=10000).contains(&self.protocols.max_positions_per_wallet),
            "max_positions_per_wallet must be between 1 and 10000"
        );
        self.validate_v4_hints()?;
        self.validate_morpho_hints(chain_id)?;
        let mut markets = std::collections::HashSet::new();
        for market in &self.protocols.aave_markets {
            ensure!(
                ["v3-core", "v3-lido", "v3-etherfi", "v2-core"].contains(&market.as_str()),
                "Unknown Aave market {market}"
            );
            ensure!(markets.insert(market), "Duplicate Aave market {market}");
        }
        for pair in &self.protocols.uniswap_v2_pairs {
            ensure!(
                valid_ethereum_address(pair),
                "Invalid Uniswap v2 pair address"
            );
        }
        let mut markets = std::collections::HashSet::new();
        for market in &self.protocols.compound_markets {
            ensure!(
                (if chain_id == 8453 {
                    &["usdc", "weth", "usdbc", "usds"][..]
                } else if chain_id == 42161 {
                    &["usdc", "usdc.e", "usdt", "weth"][..]
                } else if [143, 56, 4663, 43114].contains(&chain_id) {
                    &[][..]
                } else {
                    &["usdc", "weth", "usdt"][..]
                })
                .contains(&market.as_str()),
                "Unknown Compound v3 market {market}"
            );
            ensure!(
                markets.insert(market),
                "Duplicate Compound v3 market {market}"
            );
        }
        validate_http_url(&self.rpc_url)?;
        validate_http_url(&self.tokens.registry_url)?;
        validate_http_url(&self.prices.api_url)?;
        ensure!(
            self.refresh_every_blocks > 0,
            "refresh_every_blocks must be positive"
        );
        ensure!(
            self.poll_interval_ms >= 100,
            "poll_interval_ms must be at least 100"
        );
        ensure!(
            (1..=500).contains(&self.multicall_batch_size),
            "multicall_batch_size must be between 1 and 500"
        );
        ensure!(
            self.prices.max_price_age_seconds > 0,
            "max_price_age_seconds must be positive"
        );
        ensure!(
            self.prices.min_confidence > Decimal::ZERO
                && self.prices.min_confidence <= Decimal::ONE,
            "min_confidence must be greater than 0 and at most 1"
        );
        for address in &self.tokens.extra {
            ensure!(
                valid_ethereum_address(address),
                "Invalid Ethereum extra token address"
            );
        }
        validate_wallets(
            match chain_id {
                8453 => "base",
                42161 => "arbitrum",
                43114 => "avalanche",
                143 => "monad",
                56 => "bsc",
                4663 => "robinhood",
                _ => "ethereum",
            },
            &self.wallets,
            valid_ethereum_address,
            match chain_id {
                8453 => "Base",
                42161 => "Arbitrum One",
                43114 => "Avalanche C-Chain",
                143 => "Monad",
                56 => "BNB Smart Chain",
                4663 => "Robinhood Chain",
                _ => "Ethereum",
            },
        )
    }
}

impl EvmConfig {
    fn validate_morpho_hints(&self, chain_id: u64) -> Result<()> {
        let protocols = &self.protocols;
        if protocols.morpho_market_ids.is_empty() && protocols.morpho_vault_addresses.is_empty() {
            return Ok(());
        }
        ensure!(
            chain_id == 56 && protocols.morpho,
            "Configured Morpho coverage requires the BSC Morpho reader"
        );
        let mut total = 0usize;
        for (hints, markets) in [
            (&protocols.morpho_market_ids, true),
            (&protocols.morpho_vault_addresses, false),
        ] {
            ensure!(hints.len() <= 1000, "Too many configured Morpho wallets");
            let mut owners = BTreeSet::new();
            for (owner, ids) in hints {
                ensure!(
                    valid_ethereum_address(owner) && owners.insert(owner.to_ascii_lowercase()),
                    "Invalid or duplicate configured Morpho wallet"
                );
                ensure!(
                    !ids.is_empty() && ids.len() <= protocols.max_positions_per_wallet,
                    "Invalid number of configured Morpho identities for wallet"
                );
                let mut unique = BTreeSet::new();
                for id in ids {
                    let valid = if markets {
                        id.starts_with("0x")
                            && id
                                .parse::<alloy_primitives::B256>()
                                .is_ok_and(|id| !id.is_zero())
                    } else {
                        valid_ethereum_address(id) && !id[2..].bytes().all(|b| b == b'0')
                    };
                    ensure!(
                        valid && unique.insert(id.to_ascii_lowercase()),
                        "Invalid or duplicate configured Morpho identity"
                    );
                }
                total += ids.len();
                ensure!(total <= 10000, "Too many configured Morpho identities");
            }
        }
        Ok(())
    }

    fn validate_v4_hints(&self) -> Result<()> {
        use alloy_primitives::U256;
        use std::{collections::BTreeSet, str::FromStr};
        let hints = &self.protocols.uniswap_v4_nft_ids;
        ensure!(hints.len() <= 1000, "Too many v4 hint owners");
        let mut owners = BTreeSet::new();
        let mut total = 0usize;
        for (owner, ids) in hints {
            ensure!(
                valid_ethereum_address(owner) && owners.insert(owner.to_ascii_lowercase()),
                "Invalid/duplicate v4 hint owner"
            );
            ensure!(
                ids.len() <= self.protocols.max_positions_per_wallet,
                "V4 hints exceed max_positions_per_wallet"
            );
            let mut unique = BTreeSet::new();
            for id in ids {
                let id =
                    U256::from_str(id).map_err(|_| anyhow::anyhow!("Invalid v4 NFT hint ID"))?;
                ensure!(
                    id != U256::ZERO && unique.insert(id),
                    "Invalid/duplicate v4 NFT hint ID"
                );
            }
            total += ids.len();
            ensure!(total <= 10000, "Too many v4 NFT hints");
        }
        Ok(())
    }
}
