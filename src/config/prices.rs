//! Shared settings for timestamped DefiLlama reference quotes.
use rust_decimal::Decimal;
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReferencePriceConfig {
    pub api_url: String,
    pub max_price_age_seconds: u64,
    pub min_confidence: Decimal,
}
impl Default for ReferencePriceConfig {
    fn default() -> Self {
        Self {
            api_url: "https://coins.llama.fi".into(),
            max_price_age_seconds: 1200,
            min_confidence: Decimal::new(9, 1),
        }
    }
}
