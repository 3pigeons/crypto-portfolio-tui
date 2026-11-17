//! One fresh metadata/mark response, shared by every wallet. Resolve prices by
//! token and market identity: both metadata arrays can have gaps in their IDs.
use super::{HYPE, USDC};
use crate::{config::valid_hyperliquid_token, model::decimal};
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Token {
    pub id: String,
    pub name: String,
}

pub(super) struct Markets {
    pub tokens: BTreeMap<u64, Token>,
    pub prices: BTreeMap<String, Decimal>,
}

impl Markets {
    pub fn parse(value: &Value) -> Result<Self> {
        let pair = value
            .as_array()
            .context("Invalid spot metadata/context response")?;
        ensure!(pair.len() == 2, "Incomplete spot metadata/context response");
        let tokens = pair[0]["tokens"]
            .as_array()
            .context("Missing spot token metadata")?;
        let universe = pair[0]["universe"]
            .as_array()
            .context("Missing spot market metadata")?;
        let contexts = pair[1].as_array().context("Missing spot asset contexts")?;
        ensure!(
            tokens.len() <= 50_000 && universe.len() <= 100_000 && contexts.len() <= 100_000,
            "HyperCore spot directory exceeds limit"
        );
        let mut output = Self {
            tokens: BTreeMap::new(),
            prices: BTreeMap::from([(USDC.into(), Decimal::ONE)]),
        };
        let mut ids = BTreeSet::new();
        for row in tokens {
            let index = row["index"].as_u64().context("Missing spot token index")?;
            let id = row["tokenId"]
                .as_str()
                .context("Missing spot token ID")?
                .to_ascii_lowercase();
            ensure!(
                valid_hyperliquid_token(&id) && ids.insert(id.clone()),
                "Invalid/duplicate spot token ID"
            );
            let name = row["name"].as_str().context("Missing spot token name")?;
            ensure!(
                !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control),
                "Invalid spot token name"
            );
            ensure!(
                output
                    .tokens
                    .insert(
                        index,
                        Token {
                            id,
                            name: name.into()
                        }
                    )
                    .is_none(),
                "Duplicate spot token index"
            );
        }
        ensure!(
            output.tokens.get(&0).is_some_and(|token| token.id == USDC),
            "HyperCore spot directory is missing mainnet USDC"
        );
        let mut by_coin = BTreeMap::new();
        for context in contexts {
            if let Some(coin) = context["coin"].as_str() {
                ensure!(
                    by_coin.insert(coin, context).is_none(),
                    "Duplicate spot price context"
                );
            }
        }
        let mut markets = Vec::new();
        let mut indices = BTreeSet::new();
        for row in universe {
            let index = row["index"].as_u64().context("Missing spot market index")?;
            ensure!(indices.insert(index), "Duplicate spot market index");
            let name = row["name"].as_str().context("Missing spot market name")?;
            let token_ids = row["tokens"]
                .as_array()
                .context("Missing spot market tokens")?;
            ensure!(token_ids.len() == 2, "Invalid spot market token pair");
            let base = token_ids[0].as_u64().context("Invalid base token index")?;
            let quote = token_ids[1].as_u64().context("Invalid quote token index")?;
            ensure!(
                base != quote
                    && output.tokens.contains_key(&base)
                    && output.tokens.contains_key(&quote),
                "Spot market references unknown token"
            );
            // Current responses identify contexts by coin. Older documented
            // responses omit it and are indexed by the market's numeric ID.
            let context = by_coin.get(name).copied().or_else(|| {
                usize::try_from(index)
                    .ok()
                    .and_then(|i| contexts.get(i))
                    .filter(|context| context.get("coin").is_none())
            });
            let price = context
                .and_then(|c| decimal(&c["markPx"]).ok())
                .filter(|p| *p > Decimal::ZERO);
            if let Some(price) = price {
                markets.push((index, base, quote, price));
            }
        }
        markets.sort_by_key(|(index, ..)| *index);
        // Prefer direct USDC pairs; then resolve bounded quote-currency paths.
        // No assumption that USDH/USDT/other stablecoins equal one dollar.
        for _ in 0..8 {
            let mut discovered = Vec::new();
            for (_, base, quote, mark) in &markets {
                let base = &output.tokens[base].id;
                let quote = &output.tokens[quote].id;
                if !output.prices.contains_key(base)
                    && let Some(price) = output.prices.get(quote).and_then(|p| p.checked_mul(*mark))
                {
                    discovered.push((base.clone(), price));
                }
            }
            if discovered.is_empty() {
                break;
            }
            for (id, price) in discovered {
                output.prices.entry(id).or_insert(price);
            }
        }
        Ok(output)
    }

    pub fn hype(&self) -> Option<&Token> {
        self.tokens.values().find(|token| token.id == HYPE)
    }
}
