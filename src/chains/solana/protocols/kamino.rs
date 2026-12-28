use crate::{
    chains::solana::Solana,
    config::Wallet,
    model::{Position, SourceSnapshot, optional_decimal},
};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::HashSet;

impl Solana {
    pub async fn kamino(&self, wallet: &Wallet, cursor: u64) -> Result<SourceSnapshot> {
        let data = self
            .http
            .json(
                self.http
                    .client
                    .get(format!("{}/portfolio/{}", self.api_url, wallet.address)),
            )
            .await
            .context("Kamino portfolio")?;
        let mut source = parse_portfolio(&data, wallet, cursor)?;
        if self.config.liquidity.enabled && self.config.liquidity.kamino {
            source.notices.retain(|notice| {
                notice != "Kamino liquidity positions exist and are outside configured coverage"
            });
        }
        Ok(source)
    }
}

pub fn parse_portfolio(data: &Value, wallet: &Wallet, cursor: u64) -> Result<SourceSnapshot> {
    let now = Timestamp::now();
    let mut positions = Vec::new();
    let mut notices = Vec::new();
    let mut freshness = Vec::new();
    let mut seen = HashSet::new();
    for section in ["lending", "multiply"] {
        let rows = data[section]
            .as_array()
            .context("Missing Kamino position array")?;
        let state = &data["sections"][section];
        let indexed = state["indexed"]
            .as_bool()
            .context("Missing Kamino indexing state")?;
        let errors = match state.get("errors") {
            Some(errors) => errors
                .as_array()
                .context("Invalid Kamino section errors")?
                .as_slice(),
            None => &[],
        };
        // Wallets with no positions can have no indexing record or timestamps.
        // A reported appliedSlot still covers all position changes through that
        // slot; without that bound or with upstream errors, retain the warnings.
        if !indexed
            && rows.is_empty()
            && errors.is_empty()
            && state
                .get("positionsRefreshedOn")
                .is_some_and(Value::is_null)
            && state.get("pricesRefreshedOn").is_some_and(Value::is_null)
            && let Some(slot) = state["appliedSlot"].as_u64().filter(|slot| *slot > 0)
        {
            freshness.push(format!(
                "{section} no positions reported · API applied slot {slot}"
            ));
            continue;
        }
        if !indexed {
            notices.push(format!("{section} is not indexed yet"));
        }
        for kind in ["positionsRefreshedOn", "pricesRefreshedOn"] {
            match state[kind]
                .as_str()
                .and_then(|s| s.parse::<Timestamp>().ok())
            {
                Some(at) => {
                    let age = now.duration_since(at).as_secs();
                    freshness.push(format!(
                        "{section} {} {age}s",
                        if kind == "positionsRefreshedOn" {
                            "positions"
                        } else {
                            "prices"
                        }
                    ));
                    if !(-30..=300).contains(&age) {
                        notices.push(format!("{section} {kind} is stale ({age}s)"));
                    }
                }
                None => notices.push(format!("{section} {kind} unavailable")),
            }
        }
        if let Some(slot) = state["appliedSlot"].as_u64() {
            freshness.push(format!("{section} indexed slot {slot}"));
        } else {
            notices.push(format!("{section} applied slot unavailable"));
        }
        for error in errors {
            notices.push(format!(
                "{section}: {}",
                error["code"].as_str().unwrap_or("upstream error")
            ));
        }
        for row in rows {
            let id = row["obligation"]
                .as_str()
                .context("Missing Kamino obligation")?;
            ensure!(
                seen.insert(id.to_owned()),
                "Duplicate Kamino obligation across sections"
            );
            let assets = optional_decimal(&row["totalDepositValue"])?;
            let debt = optional_decimal(&row["totalBorrowValue"])?;
            ensure!(
                assets.is_none_or(|v| v >= Decimal::ZERO)
                    && debt.is_none_or(|v| v >= Decimal::ZERO),
                "Negative Kamino asset/debt value"
            );
            let net = assets.zip(debt).and_then(|(a, b)| a.checked_sub(b));
            let tokens = |field: &str| -> String {
                row[field]
                    .as_array()
                    .map(|rows| {
                        rows.iter()
                            .map(|token| {
                                format!(
                                    "{} {} [{}]",
                                    token["amount"].as_str().unwrap_or("?"),
                                    token["symbol"].as_str().unwrap_or("?"),
                                    token["mint"].as_str().unwrap_or("?")
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default()
            };
            positions.push(Position {
                id: id.into(),
                name: if section == "multiply" {
                    "Multiply".into()
                } else {
                    "Lending".into()
                },
                mint: None,
                amount: None,
                accounts: vec![id.into()],
                components: vec![],
                reserved_amount: None,
                valuation_error: None,
                assets_usd: assets,
                debt_usd: debt,
                net_usd: net,
                price_usd: None,
                price_slot: None,
                price_source: None,
                details: format!(
                    "Obligation {id} · market {}\nCollateral: {}\nBorrowed: {}",
                    row["market"].as_str().unwrap_or("?"),
                    tokens("deposits"),
                    tokens("borrows")
                ),
                ignored: false,
                trust: None,
                ltv: optional_decimal(&row["ltv"])?,
                liquidation_ltv: optional_decimal(&row["liquidationLtv"])?,
            });
        }
    }
    for section in ["leverage", "liquidity", "earn", "privateCredit", "staking"] {
        if data[section]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
        {
            notices.push(format!(
                "Kamino {section} positions exist and are outside configured coverage"
            ));
        }
    }
    Ok(SourceSnapshot {
        chain: "solana".into(),
        wallet: wallet.address.clone(),
        label: wallet.label.clone(),
        source: "Kamino".into(),
        cursor,
        state_cursor: None,
        fetched_at: now,
        positions,
        notices,
        freshness: format!(
            "Indexed API (separate from wallet snapshot) · {}",
            freshness.join(" · ")
        ),
    })
}
