//! Preserve wallet-associated event records as notes, never as inferred net deltas.
use super::transaction::{address, number, uint, units};
use crate::activity::display_text;
use anyhow::{Context, Result, ensure};
use serde_json::Value;

pub(super) struct Transfers {
    pub related: bool,
    pub summary: &'static str,
    pub notes: Vec<String>,
}
pub(super) fn parse(row: &Value, wallet: &str) -> Result<Transfers> {
    let mut output = Transfers {
        related: false,
        summary: "Wallet transfer activity",
        notes: Vec::new(),
    };
    let mut count = 0;
    for (field, token_field, label) in [
        ("erc20Transfers", "erc20Token", "ERC-20"),
        ("erc721Transfers", "erc721Token", "ERC-721"),
        ("erc1155Transfers", "erc1155Token", "ERC-1155"),
        ("internalTransactions", "", "Internal AVAX"),
    ] {
        let Some(value) = row.get(field).filter(|v| !v.is_null()) else {
            continue;
        };
        let records = value.as_array().context("Invalid Glacier transfer list")?;
        ensure!(
            records.len() <= 5000,
            "Glacier transfer list exceeds record limit"
        );
        for record in records {
            let from = address(&record["from"])?;
            let to = address(&record["to"])?;
            if !from.eq_ignore_ascii_case(wallet) && !to.eq_ignore_ascii_case(wallet) {
                continue;
            }
            output.related = true;
            count += 1;
            let note = if token_field.is_empty() {
                let value = units(uint(&record["value"])?, 18);
                let reverted = match record.get("isReverted") {
                    Some(Value::Bool(true)) => "yes",
                    Some(Value::Bool(false)) => "no",
                    None | Some(Value::Null) => "unknown",
                    _ => anyhow::bail!("Invalid Glacier internal-call status"),
                };
                output.summary = "Internal AVAX activity";
                format!("Internal call record: {value} AVAX · {from} → {to} · reverted: {reverted}")
            } else {
                let token = &record[token_field];
                // Token metadata, prices and reputation never enter valuation.
                let contract = token["address"]
                    .as_str()
                    .filter(|s| crate::config::valid_ethereum_address(s))
                    .context("Invalid Glacier transfer token")?;
                let symbol = token["symbol"]
                    .as_str()
                    .map(|s| display_text(s, 24))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| label.into());
                let amount = if label == "ERC-20" {
                    let decimals = number(&token["decimals"])?;
                    ensure!(decimals <= 255, "Invalid Glacier token decimals");
                    units(uint(&record["value"])?, decimals as usize)
                } else {
                    let id = uint(&token["tokenId"])?;
                    format!(
                        "token #{id}{}",
                        record
                            .get("value")
                            .map(uint)
                            .transpose()?
                            .map(|v| format!(" × {v}"))
                            .unwrap_or_default()
                    )
                };
                output.summary = match label {
                    "ERC-20" => "ERC-20 transfer activity",
                    "ERC-721" => "ERC-721 transfer activity",
                    _ => "ERC-1155 transfer activity",
                };
                format!("Recorded {label} transfer: {amount} {symbol} · {contract} · {from} → {to}")
            };
            if output.notes.len() < 32 {
                output.notes.push(note);
            }
        }
    }
    if count > 32 {
        output.notes.push(format!(
            "{} more wallet-related transfer records omitted from details",
            count - 32
        ));
    }
    Ok(output)
}
