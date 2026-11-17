//! Normalize explorer records without inferring swaps or net balance changes.
use crate::{
    activity::{Transaction, TransactionDetails, TransactionStatus, display_text},
    config::valid_ethereum_address,
};
use alloy_primitives::{B256, U256};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use serde_json::Value;
use std::str::FromStr;

pub(super) fn parse(row: &Value, wallet: &str, symbol: &str) -> Result<Option<Transaction>> {
    let signature = hash(
        row["hash"]
            .as_str()
            .context("Missing Blockscout transaction hash")?,
    )?;
    let from = address(&row["from"])?;
    let recipient = row
        .get("to")
        .context("Missing Blockscout transaction recipient")?;
    let to = (!recipient.is_null())
        .then(|| address(recipient))
        .transpose()?;
    let signed = from.eq_ignore_ascii_case(wallet);
    ensure!(
        signed
            || to
                .as_deref()
                .is_some_and(|to| to.eq_ignore_ascii_case(wallet)),
        "Blockscout returned a transaction unrelated to the wallet"
    );
    let block = row
        .get("block_number")
        .context("Missing Blockscout execution block")?;
    if block.is_null() {
        return Ok(None);
    } // Pending entries are not completed activity.
    let block = number(block)?;
    let index = row
        .get("position")
        .filter(|v| !v.is_null())
        .map(number)
        .transpose()?
        .map(u32::try_from)
        .transpose()
        .context("Blockscout transaction index exceeds u32")?;
    let at = row
        .get("timestamp")
        .context("Missing Blockscout timestamp field")?;
    let at = if at.is_null() {
        None
    } else {
        Some(
            at.as_str()
                .context("Invalid Blockscout timestamp")?
                .parse::<Timestamp>()
                .context("Invalid Blockscout timestamp")?,
        )
    };
    let status = match row
        .get("status")
        .context("Missing Blockscout transaction status")?
    {
        Value::Null => TransactionStatus::Unknown,
        Value::String(s) if s == "ok" => TransactionStatus::Success,
        Value::String(s) if s == "error" => TransactionStatus::Failed,
        _ => anyhow::bail!("Invalid Blockscout transaction status"),
    };
    let input = row["raw_input"]
        .as_str()
        .context("Missing Blockscout calldata")?;
    ensure!(
        input.starts_with("0x")
            && input.len() % 2 == 0
            && input.len() <= 2_097_154
            && input[2..].bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid Blockscout calldata"
    );
    let value = uint(&row["value"])?;
    let summary = summary(row, wallet, input, value, status, symbol);
    // Use the explorer's actual total. gasUsed × gasPrice can miss L2 fee
    // components, and an estimated maximum is not a paid fee.
    let fee = match row.get("fee").filter(|v| !v.is_null()) {
        Some(fee) if fee["type"] == "actual" && !fee["value"].is_null() => Some(format!(
            "{} {symbol}{}",
            native(uint(&fee["value"])?),
            if signed { "" } else { " (paid by sender)" }
        )),
        _ => None,
    };
    let mut notes = vec![
        "Source: Blockscout indexed account transactions; includes direct sender/recipient matches only.".into(),
        format!("From: {from}"),
        format!("To: {}", to.as_deref().unwrap_or("contract creation")),
        format!("Requested top-level value: {} {symbol}; not a net wallet balance change", native(value)),
    ];
    if row["fee"]["type"] == "maximum" {
        notes.push("Explorer returned an estimated maximum fee; paid fee remains unknown.".into());
    }
    if !row["gas_used"].is_null() {
        notes.push(format!("Receipt gas used: {}", uint(&row["gas_used"])?));
    }
    if input.len() > 2 {
        notes.push(format!(
            "Calldata prefix: {}{}",
            input.chars().take(258).collect::<String>(),
            if input.len() > 258 { "…" } else { "" }
        ));
    }
    let mut programs = Vec::new();
    if input != "0x" || row["to"]["is_contract"] == true {
        programs.extend(to);
    }
    if let Some(created) = row.get("created_contract").filter(|v| !v.is_null()) {
        programs.push(address(created)?);
    }
    let error = (status == TransactionStatus::Failed).then(|| {
        row["revert_reason"]
            .as_str()
            .map(|s| display_text(s, 512))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                "Transaction failed; requested value is not a completed transfer.".into()
            })
    });
    Ok(Some(Transaction {
        signature,
        slot: Some(block),
        block_offset: index,
        at,
        status,
        summary,
        details: Some(TransactionDetails {
            fee,
            wallet_signed: Some(signed),
            programs,
            notes,
            error,
            ..Default::default()
        }),
    }))
}
fn summary(
    row: &Value,
    wallet: &str,
    input: &str,
    value: U256,
    status: TransactionStatus,
    symbol: &str,
) -> String {
    let signed = row["from"]["hash"]
        .as_str()
        .is_some_and(|from| from.eq_ignore_ascii_case(wallet));
    let to = row["to"]["hash"].as_str();
    if to.is_none() {
        return "Contract creation".into();
    }
    if input == "0x" {
        if status != TransactionStatus::Success {
            return format!("Requested {} {symbol} transfer", native(value));
        }
        let verb = match (signed, to.is_some_and(|to| to.eq_ignore_ascii_case(wallet))) {
            (true, true) => "Self transfer",
            (true, _) => "Sent",
            _ => "Received",
        };
        return format!("{verb} {} {symbol}", native(value));
    }
    if let Some(method) = row["method"]
        .as_str()
        .filter(|s| !s.starts_with("0x") && !s.is_empty())
    {
        return format!("Call {}", display_text(method, 80));
    }
    match input.get(..10) {
        Some("0x095ea7b3") => "Call approve".into(),
        Some("0xa9059cbb") => "Call transfer".into(),
        Some("0x23b872dd") => "Call transferFrom".into(),
        Some(selector) => format!("Contract call {selector}"),
        None => "Contract call".into(),
    }
}
pub(super) fn hash(value: &str) -> Result<String> {
    let value = B256::from_str(value).context("Invalid Blockscout transaction hash")?;
    ensure!(
        value != B256::ZERO,
        "Blockscout returned a zero transaction hash"
    );
    Ok(format!("{value:#x}"))
}
fn address(value: &Value) -> Result<String> {
    Ok(value["hash"]
        .as_str()
        .filter(|s| valid_ethereum_address(s))
        .context("Invalid Blockscout transaction address")?
        .to_ascii_lowercase())
}
fn number(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
        .context("Invalid Blockscout execution number")
}
fn uint(value: &Value) -> Result<U256> {
    let text = value
        .as_str()
        .context("Invalid Blockscout integer string")?;
    ensure!(
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()),
        "Invalid Blockscout unsigned integer"
    );
    U256::from_str(text).context("Blockscout quantity exceeds uint256")
}
fn native(value: U256) -> String {
    let text = format!("{value:0>19}");
    let split = text.len() - 18;
    format!("{}.{}", &text[..split], &text[split..])
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}
