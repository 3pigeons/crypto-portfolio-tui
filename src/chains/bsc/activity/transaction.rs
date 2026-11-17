//! Normalize indexed BSC records without trusting floating-point value/USD fields.
use crate::{
    activity::{Transaction, TransactionDetails, TransactionStatus, display_text},
    config::valid_ethereum_address,
};
use alloy_primitives::{B256, U256};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use serde_json::Value;
use std::str::FromStr;

pub(super) fn parse(row: &Value, wallet: &str, full: bool) -> Result<Transaction> {
    let signature = format!(
        "{:#x}",
        hash(
            row["hash"]
                .as_str()
                .context("Missing Binplorer transaction hash")?
        )?
    );
    if let Some(chain) = row.get("chainId") {
        ensure!(
            number(chain)? == 56,
            "Binplorer returned a different chain; expected BSC 56"
        );
    }
    let from = address(&row["from"])?;
    let recipient = row
        .get("to")
        .context("Missing Binplorer transaction recipient")?;
    let to = (!recipient.is_null())
        .then(|| address(recipient))
        .transpose()?;
    let signed = from.eq_ignore_ascii_case(wallet);
    ensure!(
        signed
            || to
                .as_deref()
                .is_some_and(|to| to.eq_ignore_ascii_case(wallet)),
        "Binplorer returned a transaction unrelated to the wallet"
    );
    let timestamp = number(&row["timestamp"])?;
    ensure!(
        timestamp > 0,
        "Binplorer transaction timestamp is missing or pending"
    );
    let at = Timestamp::new(i64::try_from(timestamp)?, 0)
        .ok()
        .context("Invalid Binplorer timestamp")?;
    let status = match row.get("success") {
        Some(Value::Bool(true)) => TransactionStatus::Success,
        Some(Value::Bool(false)) => TransactionStatus::Failed,
        None | Some(Value::Null) => TransactionStatus::Unknown,
        _ => anyhow::bail!("Invalid Binplorer transaction success flag"),
    };
    let value = uint(&row["rawValue"])?;
    let input = row
        .get("input")
        .filter(|v| !v.is_null())
        .map(|v| {
            let input = v.as_str().context("Invalid Binplorer calldata")?;
            ensure!(
                input.starts_with("0x")
                    && input.len() % 2 == 0
                    && input.len() <= 2_097_154
                    && input[2..].bytes().all(|b| b.is_ascii_hexdigit()),
                "Invalid Binplorer calldata"
            );
            Ok::<_, anyhow::Error>(input)
        })
        .transpose()?;
    let (slot, block_offset) = if full {
        ensure!(
            status != TransactionStatus::Unknown,
            "Binplorer transaction execution status is not available"
        );
        (
            Some(number(&row["blockNumber"])?),
            Some(
                u32::try_from(number(&row["transactionIndex"])?)
                    .context("Binplorer transaction index exceeds u32")?,
            ),
        )
    } else {
        (None, None)
    };
    let summary = summary(row, wallet, to.as_deref(), value, status, input);
    let gas_used = row
        .get("gasUsed")
        .filter(|v| !v.is_null())
        .map(uint)
        .transpose()?;
    let gas_price = row
        .get("gasPrice")
        .filter(|v| !v.is_null())
        .map(uint)
        .transpose()?;
    let effective_price = row
        .get("effectiveGasPrice")
        .filter(|v| !v.is_null())
        .map(uint)
        .transpose()?;
    let fee = gas_used
        .zip(effective_price)
        .map(|(gas, price)| {
            gas.checked_mul(price)
                .context("Binplorer fee exceeds uint256")
        })
        .transpose()?
        .map(|fee| {
            format!(
                "{} BNB{}",
                native(fee),
                if signed { "" } else { " (paid by sender)" }
            )
        });
    let mut notes=vec![
        "Source: Binplorer shared free API. Indexed activity can lag the live chain.".into(),
        "Coverage: direct sender/recipient transactions; token-only receipts and internal transfers are not separately indexed here.".into(),
        format!("From: {from}"),
        format!("To: {}",to.as_deref().unwrap_or("contract creation")),
        format!("Requested top-level value: {} BNB; not a net wallet balance change",native(value)),
    ];
    if !full {
        notes.push("The list supplies no block/index or full execution details. Enter loads the selected transaction only.".into());
    }
    if full && input.is_none() {
        notes.push("Calldata was not supplied by the transaction API.".into());
    }
    if let Some(gas) = gas_used {
        notes.push(format!("Indexed gas used: {gas}"));
    }
    if let Some(price) = gas_price {
        notes.push(format!("Reported transaction gasPrice: {price} wei/gas; not assumed to be the receipt effective price."));
    }
    if full && fee.is_none() {
        notes.push("Actual paid fee is unknown without a reported effective gas price; no estimate is shown as a paid fee.".into());
    }
    if let Some(input) = input.filter(|s| s.len() > 2) {
        notes.push(format!(
            "Calldata prefix: {}{}",
            input.chars().take(258).collect::<String>(),
            if input.len() > 258 { "…" } else { "" }
        ));
    }
    let mut programs = Vec::new();
    if input.is_some_and(|input| input != "0x") {
        programs.extend(to);
    }
    if let Some(created) = row
        .get("creates")
        .filter(|v| !v.is_null() && v.as_str() != Some(""))
    {
        programs.push(address(created)?);
    }
    Ok(Transaction {
        signature,
        slot,
        block_offset,
        at: Some(at),
        status,
        summary,
        details: Some(TransactionDetails {
            incomplete: !full,
            fee,
            wallet_signed: Some(signed),
            programs,
            notes,
            error: (status == TransactionStatus::Failed)
                .then(|| "Execution failed; requested value is not a completed transfer.".into()),
            ..Default::default()
        }),
    })
}
fn summary(
    row: &Value,
    wallet: &str,
    to: Option<&str>,
    value: U256,
    status: TransactionStatus,
    input: Option<&str>,
) -> String {
    if to.is_none() {
        return "Contract creation".into();
    }
    let Some(input) = input else {
        return if status == TransactionStatus::Failed {
            format!("Failed transaction · {} BNB value", native(value))
        } else {
            format!("Transaction · {} BNB value", native(value))
        };
    };
    if input == "0x" {
        if status != TransactionStatus::Success {
            return format!("Requested {} BNB transfer", native(value));
        }
        let signed = row["from"]
            .as_str()
            .is_some_and(|from| from.eq_ignore_ascii_case(wallet));
        let verb = match (signed, to.is_some_and(|to| to.eq_ignore_ascii_case(wallet))) {
            (true, true) => "Self transfer",
            (true, _) => "Sent",
            _ => "Received",
        };
        return format!("{verb} {} BNB", native(value));
    }
    if let Some(name) = row["functionName"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        return format!(
            "Call {}",
            display_text(name.split('(').next().unwrap_or(name), 80)
        );
    }
    match input.get(..10) {
        Some("0x095ea7b3") => "Call approve".into(),
        Some("0xa9059cbb") => "Call transfer".into(),
        Some("0x23b872dd") => "Call transferFrom".into(),
        Some(selector) => format!("Contract call {selector}"),
        None => "Contract call".into(),
    }
}
pub(super) fn hash(text: &str) -> Result<B256> {
    let value = B256::from_str(text).context("Invalid Binplorer transaction hash")?;
    ensure!(
        value != B256::ZERO,
        "Binplorer returned a zero transaction hash"
    );
    Ok(value)
}
fn address(value: &Value) -> Result<String> {
    Ok(value
        .as_str()
        .filter(|s| valid_ethereum_address(s))
        .context("Invalid Binplorer transaction address")?
        .to_ascii_lowercase())
}
fn number(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
        .context("Invalid Binplorer execution number")
}
fn uint(value: &Value) -> Result<U256> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) if number.as_u64().is_some() => number.to_string(),
        _ => anyhow::bail!("Invalid Binplorer unsigned integer"),
    };
    ensure!(
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()),
        "Invalid Binplorer unsigned integer"
    );
    U256::from_str(&text).context("Binplorer value exceeds uint256")
}
fn native(value: U256) -> String {
    let text = format!("{value:0>19}");
    let split = text.len() - 18;
    format!("{}.{}", &text[..split], &text[split..])
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}
