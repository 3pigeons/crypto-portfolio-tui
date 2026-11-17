//! GMX Oracle API quotes are already in 10^(30-tokenDecimals) units.
//! They are reference inputs, separate from block-pinned share/pool state.
use super::abi::TokenPrice;
use crate::chains::evm::{abi, prices::Price};
use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use serde_json::Value;
use std::{collections::BTreeMap, str::FromStr};

pub(super) struct Quote {
    pub price: TokenPrice,
    pub timestamp: u64,
    pub symbol: Option<String>,
}
pub(super) struct OraclePrices(pub BTreeMap<Address, Quote>);

impl OraclePrices {
    pub fn parse(value: &Value, now: u64, max_age: u64) -> Result<Self> {
        let rows = value.as_array().context("Invalid GMX ticker response")?;
        ensure!(rows.len() <= 5000, "GMX ticker response too large");
        let mut quotes = BTreeMap::new();
        for row in rows {
            let parsed = (|| -> Option<(Address, Quote)> {
                let token = Address::from_str(row["tokenAddress"].as_str()?).ok()?;
                let min = U256::from_str(row["minPrice"].as_str()?).ok()?;
                let max = U256::from_str(row["maxPrice"].as_str()?).ok()?;
                let timestamp = row["timestamp"].as_u64()?;
                if min == U256::ZERO
                    || max < min
                    || timestamp > now.saturating_add(60)
                    || now.saturating_sub(timestamp) > max_age
                {
                    return None;
                }
                Some((
                    token,
                    Quote {
                        price: TokenPrice { min, max },
                        timestamp,
                        symbol: row["tokenSymbol"]
                            .as_str()
                            .map(|s| s.chars().filter(|c| !c.is_control()).take(32).collect()),
                    },
                ))
            })();
            if let Some((token, quote)) = parsed {
                ensure!(
                    quotes.insert(token, quote).is_none(),
                    "Duplicate GMX oracle token"
                );
            }
        }
        Ok(Self(quotes))
    }
    pub fn get(&self, token: Address) -> Result<TokenPrice> {
        // Swap-only markets have no index token; Reader ignores this input.
        if token == Address::ZERO {
            return Ok(TokenPrice {
                min: U256::ZERO,
                max: U256::ZERO,
            });
        }
        self.0
            .get(&token)
            .map(|q| q.price.clone())
            .context("Missing or stale GMX oracle input")
    }
    pub fn oldest(&self, tokens: &[Address]) -> Result<u64> {
        tokens
            .iter()
            .filter(|a| **a != Address::ZERO)
            .map(|a| {
                self.0
                    .get(a)
                    .map(|q| q.timestamp)
                    .context("Missing GMX oracle timestamp")
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .min()
            .context("No GMX oracle inputs")
    }
}

pub(super) fn reference_price(raw: U256, timestamp: u64) -> Result<Price> {
    // Reader returns a 30-decimal USD price. Round DOWN to 18 decimal USD
    // precision using integer arithmetic before entering Decimal's 96-bit range.
    let usd = abi::amount(raw / U256::from(1_000_000_000_000_u64), 18)?;
    ensure!(
        usd > Decimal::ZERO,
        "GMX pool NAV is zero or below display precision"
    );
    Ok(Price {
        usd,
        timestamp,
        confidence: Decimal::ONE,
        decimals: Some(18),
        source: "GMX Reader · lower-bound NAV",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quote_inputs_reject_stale_future_inverted_and_zero_ranges() {
        let token = "0x1111111111111111111111111111111111111111";
        for (min, max, timestamp) in [
            ("1", "2", 700),
            ("1", "2", 1061),
            ("2", "1", 1000),
            ("0", "1", 1000),
        ] {
            let value =
                json!([{"tokenAddress":token,"minPrice":min,"maxPrice":max,"timestamp":timestamp}]);
            let prices = OraclePrices::parse(&value, 1000, 120).unwrap();
            assert!(prices.get(Address::from_str(token).unwrap()).is_err());
        }
        let prices = OraclePrices::parse(&json!([]), 1000, 120).unwrap();
        assert_eq!(prices.get(Address::ZERO).unwrap().min, U256::ZERO);
    }

    #[test]
    fn duplicate_oracle_addresses_cannot_override_each_other() {
        let row = json!({"tokenAddress":"0x1111111111111111111111111111111111111111",
            "minPrice":"1","maxPrice":"2","timestamp":1000});
        assert!(OraclePrices::parse(&json!([row.clone(), row]), 1000, 120).is_err());
    }

    #[test]
    fn reader_thirty_decimal_usd_price_is_rounded_down_before_decimal_conversion() {
        let raw = U256::from_str("1234567890123456789999999999999").unwrap();
        let price = reference_price(raw, 1000).unwrap();
        assert_eq!(
            price.usd,
            Decimal::from_str_exact("1.234567890123456789").unwrap()
        );
        assert_eq!(price.decimals, Some(18));
        assert!(reference_price(U256::ZERO, 1000).is_err());
        assert!(reference_price(U256::MAX, 1000).is_err());
    }
}
