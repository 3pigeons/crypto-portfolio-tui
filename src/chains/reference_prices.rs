//! Timestamped reference quotes shared by DefiLlama-backed adapters.
use crate::{config::ReferencePriceConfig, model::decimal};
use rust_decimal::Decimal;
use serde_json::Value;

#[derive(Clone, Debug)]
pub struct Price {
    pub source: &'static str,
    pub usd: Decimal,
    pub timestamp: u64,
    pub confidence: Decimal,
    pub decimals: Option<u8>,
}

impl Price {
    pub fn description(&self) -> String {
        if self.source == "DefiLlama" {
            format!(
                "DefiLlama · timestamp {} · confidence {}",
                self.timestamp, self.confidence
            )
        } else {
            format!(
                "{} · oldest input timestamp {}",
                self.source, self.timestamp
            )
        }
    }

    pub fn fresh(&self, config: &ReferencePriceConfig, now: u64) -> bool {
        self.usd > Decimal::ZERO
            && self.confidence >= config.min_confidence
            && self.confidence <= Decimal::ONE
            && self.timestamp <= now.saturating_add(60)
            && now.saturating_sub(self.timestamp) <= config.max_price_age_seconds
    }
}

pub(crate) fn parse_price(row: &Value, config: &ReferencePriceConfig, now: u64) -> Option<Price> {
    let timestamp = row["timestamp"].as_u64()?;
    let usd = decimal(&row["price"]).ok()?;
    let confidence = decimal(&row["confidence"]).ok()?;
    let decimals = match row.get("decimals") {
        Some(value) => Some(u8::try_from(value.as_u64()?).ok()?),
        None => None,
    };
    let price = Price {
        source: "DefiLlama",
        usd,
        timestamp,
        confidence,
        decimals,
    };
    price.fresh(config, now).then_some(price)
}
