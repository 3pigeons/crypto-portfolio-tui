//! Quote and value collected positions without weakening block validation.
use crate::chains::evm::{Evm, abi::NATIVE_CURRENCY, bootstrap::Registry, protocols::ProtocolRead};
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet};

use super::{CollectedPositions, Holding};
use crate::chains::evm::prices::Price;
impl Evm {
    pub(super) async fn fetch_raw_position_prices(
        &self,
        registry: &Registry,
        holdings: &[Holding],
        protocols: &ProtocolRead,
    ) -> anyhow::Result<BTreeMap<String, Price>> {
        let accepted = |mint: &str| {
            mint == NATIVE_CURRENCY
                || registry
                    .tokens
                    .get(mint)
                    .is_some_and(|token| token.trust.accepted())
        };
        let mut requested = BTreeSet::new();
        for holding in holdings {
            if accepted(&holding.address) && !self.filter.ignore.contains(&holding.address) {
                requested.insert(holding.address.clone());
            }
        }
        for position in protocols.positions.iter().filter(|p| !p.ignored) {
            for leg in &position.legs {
                // Liability pricing never depends on token acceptance.
                if accepted(&leg.mint) || leg.kind == "debt" {
                    requested.insert(leg.mint.clone());
                }
            }
        }
        requested.retain(|mint| !protocols.prices.contains_key(mint));
        self.fetch_prices(&requested).await
    }

    pub(super) async fn fetch_position_prices(
        &self,
        collected: &mut CollectedPositions,
    ) -> BTreeMap<String, Price> {
        let mut requested = BTreeSet::new();
        for position in collected
            .sources
            .iter()
            .flat_map(|source| &source.positions)
            .filter(|position| !position.ignored)
        {
            if position.accepted()
                && position.amount.is_some()
                && let Some(mint) = &position.mint
            {
                requested.insert(mint.clone());
            }
            for leg in &position.components {
                if leg.trust.accepted() || leg.kind == "debt" {
                    requested.insert(leg.mint.clone());
                }
            }
        }
        // Protocol-specific quotes are derived from canonical Reader calls, not
        // interchangeable with generic quotes for the same receipt address.
        requested.retain(|mint| !collected.protocol_prices.contains_key(mint));
        let quotes = self.fetch_prices(&requested).await;
        self.resolve_position_prices(collected, quotes)
    }

    pub(super) fn resolve_position_prices(
        &self,
        collected: &mut CollectedPositions,
        quotes: anyhow::Result<BTreeMap<String, Price>>,
    ) -> BTreeMap<String, Price> {
        let mut prices = match quotes {
            Ok(prices) => prices,
            Err(error) => {
                for source in &mut collected.sources {
                    source
                        .notices
                        .push(format!("EVM pricing unavailable: {error:#}"));
                }
                BTreeMap::new()
            }
        };
        prices.extend(std::mem::take(&mut collected.protocol_prices));
        prices
    }
    pub(super) fn value_positions(
        &self,
        collected: &mut CollectedPositions,
        prices: &BTreeMap<String, Price>,
    ) {
        for source in &mut collected.sources {
            for position in &mut source.positions {
                if position.mint.is_none() {
                    self.value_protocol_position(position, prices, &collected.metadata);
                    continue;
                }
                let Some(price) = position
                    .mint
                    .as_ref()
                    .and_then(|address| prices.get(address))
                else {
                    continue;
                };
                if !position.accepted() {
                    continue;
                }
                if !price.fresh(&self.config.prices, Timestamp::now().as_second() as u64) {
                    continue;
                }
                if position.mint.as_deref() != Some(NATIVE_CURRENCY)
                    && price.decimals.is_some_and(|decimals| {
                        position
                            .mint
                            .as_ref()
                            .and_then(|address| collected.metadata.get(address))
                            .and_then(|info| info.decimals)
                            != Some(decimals)
                    })
                {
                    position.valuation_error =
                        Some("Price metadata decimals disagree with the on-chain token".into());
                    continue;
                }
                let Some(value) = position
                    .amount
                    .and_then(|amount| amount.checked_mul(price.usd))
                else {
                    position.valuation_error =
                        Some("EVM USD value exceeds exact decimal precision".into());
                    continue;
                };
                position.assets_usd = Some(value);
                position.net_usd = Some(value);
                position.price_usd = Some(price.usd);
                position.price_source = Some(format!(
                    "DefiLlama · timestamp {} · confidence {}",
                    price.timestamp, price.confidence
                ));
                position.details.push_str(&format!(
                    "\nDefiLlama USD quote {} · quote timestamp {} · confidence {}",
                    price.usd, price.timestamp, price.confidence
                ));
            }
        }
        for source in &mut collected.sources {
            source.fetched_at = Timestamp::now();
            for position in &mut source.positions {
                if let Some(error) = &position.valuation_error {
                    position.details.push_str(&format!("\nUnpriced: {error}"));
                } else if position.accepted() && position.net_usd.is_none() {
                    position
                        .details
                        .push_str("\nUnpriced: missing, stale, or low-confidence DefiLlama quote");
                }
            }
        }
    }
}
