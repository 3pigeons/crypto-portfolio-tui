//! DefiLlama quotes use timestamps, not Ethereum block numbers.
use super::network::Network;
use super::{Evm, abi::NATIVE_CURRENCY};
use crate::config::EvmPriceConfig;
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub use crate::chains::reference_prices::Price;

pub fn price_key(address: &str) -> String {
    price_key_for_network(address, Network::Ethereum)
}

pub fn price_key_for_network(address: &str, network: Network) -> String {
    if address == NATIVE_CURRENCY {
        network.native_price_key().into()
    } else {
        format!("{}:{address}", network.token_price_namespace())
    }
}

pub fn parse_prices(
    value: &Value,
    requested: &BTreeSet<String>,
    config: &EvmPriceConfig,
    now: u64,
) -> Result<BTreeMap<String, Price>> {
    parse_prices_for_network(value, requested, config, now, Network::Ethereum)
}

pub fn parse_prices_for_network(
    value: &Value,
    requested: &BTreeSet<String>,
    config: &EvmPriceConfig,
    now: u64,
    network: Network,
) -> Result<BTreeMap<String, Price>> {
    let coins = value["coins"]
        .as_object()
        .context("Invalid DefiLlama price response")?;
    let mut prices = BTreeMap::new();
    for address in requested {
        let Some(row) = coins.get(&price_key_for_network(address, network)) else {
            continue;
        };
        if let Some(price) = crate::chains::reference_prices::parse_price(row, config, now) {
            prices.insert(address.clone(), price);
        }
    }
    Ok(prices)
}

impl Evm {
    pub(super) async fn fetch_prices(
        &self,
        requested: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, Price>> {
        let addresses: Vec<_> = requested.iter().cloned().collect();
        let chunks = addresses
            .chunks(50)
            .map(<[String]>::to_vec)
            .collect::<Vec<_>>();
        let replies: Vec<_> = crate::scheduling::try_ordered(
            2,
            (chunks).into_iter().map(|chunk| async move {
                let ids = chunk
                    .iter()
                    .map(|address| price_key_for_network(address, self.network))
                    .collect::<Vec<_>>()
                    .join(",");
                let url = format!(
                    "{}/prices/current/{ids}",
                    self.config.prices.api_url.trim_end_matches('/')
                );
                let value = self
                    .http
                    .json(self.http.client.get(url))
                    .await
                    .context("EVM prices")?;
                parse_prices_for_network(
                    &value,
                    &chunk.into_iter().collect(),
                    &self.config.prices,
                    jiff::Timestamp::now().as_second() as u64,
                    self.network,
                )
            }),
        )
        .await?;
        let prices = replies.into_iter().flatten().collect();
        Ok(prices)
    }
}
