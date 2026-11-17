//! Direct on-chain Solana liquidity: discover identities, resolve dependencies,
//! then decode quantities from the final account batches.
pub mod accounts;
mod dependencies;
pub(crate) mod discovery;
mod math;
mod quantities;
mod snapshot;
use crate::chains::solana::{TOKEN_2022_PROGRAM, TOKEN_PROGRAM, jupiter::Registry};
use accounts::Protocol;
use anyhow::{Context, Result};
pub(crate) use dependencies::dependencies;
pub(crate) use quantities::quantities;
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) type Accounts = BTreeMap<String, Value>;
const ZERO: &str = "11111111111111111111111111111111";

#[derive(Clone, Debug)]
pub struct DiscoveredPosition {
    pub protocol: Protocol,
    pub program: String,
    pub address: String,
    pub pool: String,
    pub receipt: Option<String>,
    /// Bundle account + occupied index for Orca bundled positions.
    pub bundle: Option<(String, u8)>,
}

pub(crate) fn required<'a>(accounts: &'a Accounts, key: &str) -> Result<&'a Value> {
    accounts.get(key).filter(|v| !v.is_null()).with_context(|| {
        format!("On-chain dependency {key} missing/closed at snapshot slot; retry refresh")
    })
}

pub(crate) fn token_info(account: &Value) -> Option<&Value> {
    [TOKEN_PROGRAM, TOKEN_2022_PROGRAM]
        .contains(&account["owner"].as_str()?)
        .then_some(())?;
    (account["data"]["parsed"]["type"].as_str() == Some("account")
        || account["data"]["parsed"]["info"]["tokenAmount"].is_object())
    .then_some(&account["data"]["parsed"]["info"])
}

pub(crate) fn raw_amount(info: &Value) -> Result<u64> {
    info["tokenAmount"]["amount"]
        .as_str()
        .context("Missing LP token quantity")?
        .parse()
        .context("Invalid LP token quantity")
}

fn symbol(mint: &str, registry: Option<&Registry>) -> String {
    if mint == crate::chains::solana::SOL_MINT {
        "SOL".into()
    } else {
        registry
            .and_then(|r| r.tokens.get(mint))
            .map(|t| t.symbol.clone())
            .unwrap_or_else(|| format!("{}…", &mint[..4]))
    }
}
