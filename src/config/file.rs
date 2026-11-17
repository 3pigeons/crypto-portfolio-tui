//! File syntax expands into the same per-chain runtime configuration. Wallets
//! can select several chains; chain sections contain only optional overrides.
use super::{ActivityConfig, ChainSettings, ChartConfig, CollectionConfig, Config, TokenFilter};
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    wallets: Vec<TrackedWallet>,
    #[serde(default)]
    chains: BTreeMap<String, Value>,
    #[serde(default)]
    tokens: TokenFilter,
    #[serde(default)]
    chart: ChartConfig,
    #[serde(default)]
    activity: ActivityConfig,
    #[serde(default)]
    collection: CollectionConfig,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackedWallet {
    label: String,
    address: String,
    chains: Vec<String>,
}

impl<'de> Deserialize<'de> for Config {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let mut file = FileConfig::deserialize(deserializer)?;
        for (chain, settings) in &file.chains {
            if settings.get("wallets").is_some() {
                return Err(D::Error::custom(format!(
                    "Use top-level [[wallets]] entries; chains.{chain}.wallets is not supported"
                )));
            }
        }
        let mut assignments = BTreeMap::<String, Vec<Value>>::new();
        for wallet in file.wallets {
            if wallet.chains.is_empty() {
                return Err(D::Error::custom(format!(
                    "Wallet {} must select at least one chain",
                    wallet.label
                )));
            }
            let mut seen = BTreeSet::new();
            for chain in wallet.chains {
                if !seen.insert(chain.clone()) {
                    return Err(D::Error::custom(format!(
                        "Duplicate chain {chain} for wallet {}",
                        wallet.label
                    )));
                }
                assignments
                    .entry(chain)
                    .or_default()
                    .push(json!({"label":wallet.label, "address":wallet.address}));
            }
        }
        for (chain, wallets) in assignments {
            let settings = file
                .chains
                .entry(chain.clone())
                .or_insert_with(|| json!({}));
            let settings = settings
                .as_object_mut()
                .ok_or_else(|| D::Error::custom(format!("chains.{chain} must be a table")))?;
            settings.insert("wallets".into(), Value::Array(wallets));
        }
        let chains = file
            .chains
            .into_iter()
            .map(|(chain, value)| {
                if value.get("wallets").is_none() {
                    return Err(D::Error::custom(format!(
                        "chains.{chain} has no wallet assignment; select it in a top-level wallet's chains list"
                    )));
                }
                parse_chain(&chain, value).map(|settings| (chain, settings))
            })
            .collect::<std::result::Result<_, D::Error>>()?;
        Ok(Self {
            chains,
            tokens: file.tokens,
            chart: file.chart,
            activity: file.activity,
            collection: file.collection,
        })
    }
}

fn parse_chain<E: Error>(name: &str, mut value: Value) -> std::result::Result<ChainSettings, E> {
    macro_rules! parse {
        ($variant:ident) => {
            serde_json::from_value(value)
                .map(ChainSettings::$variant)
                .map_err(|error| E::custom(format!("chains.{name}: {error}")))
        };
    }
    match name {
        "bitcoin" => parse!(Bitcoin),
        "solana" => parse!(Solana),
        "ethereum" => parse!(Ethereum),
        "arbitrum" => parse!(Arbitrum),
        "avalanche" => parse!(Avalanche),
        "base" => parse!(Base),
        "bsc" => parse!(Bsc),
        "monad" => parse!(Monad),
        "robinhood" => parse!(Robinhood),
        "hyperliquid" => parse!(Hyperliquid),
        "lighter" => parse!(Lighter),
        "thru" => {
            if let Some(protocols) = value.get_mut("protocols").and_then(Value::as_object_mut) {
                // Keep previously generated configs with an empty perps inventory usable.
                if protocols
                    .remove("perps")
                    .is_some_and(|value| !value.is_boolean())
                    || protocols
                        .remove("perps_markets")
                        .is_some_and(|value| !value.as_array().is_some_and(Vec::is_empty))
                {
                    return Err(E::custom(
                        "Thru perps has been retired; remove perps and perps_markets from chains.thru.protocols",
                    ));
                }
            }
            parse!(Thru)
        }
        _ => Err(E::custom(format!("Unsupported chain {name}"))),
    }
}
