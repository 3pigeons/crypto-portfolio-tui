//! Executed C-Chain records and wallet-scoped transfer notes, without USD guesses.
use super::transfers;
use crate::{
    activity::{Transaction, TransactionDetails, TransactionStatus},
    config::valid_ethereum_address,
};
use alloy_primitives::{B256, U256};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::str::FromStr;

pub(super) struct Entry {
    pub transaction: Transaction,
    pub block_hash: B256,
    identity: Value,
}
impl Entry {
    pub fn merge(&mut self, other: Self) -> Result<()> {
        let a = &self.transaction;
        let b = &other.transaction;
        ensure!(
            self.identity == other.identity
                && a.slot == b.slot
                && a.block_offset == b.block_offset
                && a.at == b.at
                && a.status == b.status,
            "Conflicting Glacier transaction copies"
        );
        if let (Some(old), Some(new)) = (&mut self.transaction.details, other.transaction.details) {
            for note in new.notes {
                if old.notes.len() < 64 && !old.notes.contains(&note) {
                    old.notes.push(note);
                }
            }
        }
        Ok(())
    }
}
pub(super) fn parse(row: &Value, wallet: &str) -> Result<Option<Entry>> {
    let native = row
        .get("nativeTransaction")
        .filter(|v| v.is_object())
        .context("Missing Glacier native transaction")?;
    ensure!(
        number(&native["chainId"])? == 43114,
        "Glacier returned a different chain; expected Avalanche mainnet 43114"
    );
    let signature = format!(
        "{:#x}",
        hash(
            native["txHash"]
                .as_str()
                .context("Missing Glacier transaction hash")?
        )?
    );
    let block = native
        .get("blockNumber")
        .context("Missing Glacier execution block")?;
    if block.is_null() {
        return Ok(None);
    }
    let block = number(block)?;
    let block_hash = hash(
        native["blockHash"]
            .as_str()
            .context("Missing Glacier block hash")?,
    )?;
    let index = u32::try_from(number(&native["blockIndex"])?)
        .context("Glacier transaction index exceeds u32")?;
    let seconds = number(&native["blockTimestamp"])?;
    let at = match native
        .get("blockTimestampMilliseconds")
        .filter(|v| !v.is_null())
    {
        Some(value) => {
            let milliseconds = number(value)?;
            ensure!(
                milliseconds / 1000 == seconds,
                "Glacier timestamps disagree"
            );
            Timestamp::from_millisecond(i64::try_from(milliseconds)?).ok()
        }
        None => Timestamp::new(i64::try_from(seconds)?, 0).ok(),
    }
    .context("Invalid Glacier execution timestamp")?;
    let status = match number(&native["txStatus"])? {
        0 => TransactionStatus::Failed,
        1 => TransactionStatus::Success,
        _ => anyhow::bail!("Invalid Glacier receipt status"),
    };
    let from = address(&native["from"])?;
    let recipient = native
        .get("to")
        .context("Missing Glacier transaction recipient")?;
    let to = (!recipient.is_null())
        .then(|| address(recipient))
        .transpose()?;
    let signed = from.eq_ignore_ascii_case(wallet);
    let direct = signed
        || to
            .as_deref()
            .is_some_and(|to| to.eq_ignore_ascii_case(wallet));
    let transfers = transfers::parse(row, wallet)?;
    ensure!(
        direct || transfers.related,
        "Glacier returned a transaction unrelated to the wallet"
    );
    let value = uint(&native["value"])?;
    let gas_used = optional_uint(native, "gasUsed")?;
    let gas_price = optional_uint(native, "gasPrice")?;
    let tx_type = native
        .get("txType")
        .filter(|v| !v.is_null())
        .map(number)
        .transpose()?;
    // Glacier gasPrice can be the EIP-1559 cap: a live RPC check confirmed it
    // differs from receipt effectiveGasPrice. Only explicit effective prices,
    // or legacy/type-1 prices, can establish an actual paid fee.
    let effective_price = optional_uint(native, "effectiveGasPrice")?
        .or_else(|| tx_type.filter(|kind| *kind <= 1).and(gas_price));
    let fee = gas_used
        .zip(effective_price)
        .map(|(gas, price)| {
            gas.checked_mul(price)
                .context("Glacier fee exceeds uint256")
        })
        .transpose()?
        .map(|fee| {
            format!(
                "{} AVAX{}",
                units(fee, 18),
                if signed { "" } else { " (paid by sender)" }
            )
        });
    let method = &native["method"];
    let selector = method
        .get("methodHash")
        .filter(|v| !v.is_null())
        .map(|v| {
            let s = v.as_str().context("Invalid Glacier method selector")?;
            ensure!(
                s == "0x"
                    || (s.starts_with("0x")
                        && s.len() == 10
                        && s[2..].bytes().all(|b| b.is_ascii_hexdigit())),
                "Invalid Glacier method selector"
            );
            Ok::<_, anyhow::Error>(s.to_ascii_lowercase())
        })
        .transpose()?;
    let summary = if !direct {
        transfers.summary.into()
    } else {
        summary(
            native,
            wallet,
            to.as_deref(),
            value,
            status,
            selector.as_deref(),
        )
    };
    let mut notes=vec![
        "Source: Ava Labs Glacier indexed wallet activity; supplied transfer lists are wallet-scoped, not the complete transaction.".into(),
        format!("From: {from}"),
        format!("To: {}",to.as_deref().unwrap_or("contract creation")),
        format!("Block hash: {block_hash:#x}"),
        format!("Requested top-level value: {} AVAX; not a net wallet balance change",units(value,18)),
    ];
    if let Some(gas) = gas_used {
        notes.push(format!("Indexed receipt gas used: {gas}"));
    }
    if let Some(price) = gas_price {
        notes.push(format!(
            "Transaction gasPrice: {price} wei/gas; may be a cap for EIP-1559 transactions."
        ));
    }
    if fee.is_none() {
        notes.push("Actual paid fee unavailable from these indexed fields; no gas-price-cap estimate is shown as a paid fee.".into());
    }
    notes.extend(transfers.notes);
    let mut programs = Vec::new();
    if method["callType"] == "CONTRACT_CALL" || selector.as_deref().is_some_and(|s| s != "0x") {
        programs.extend(to.clone());
    }
    let identity = json!({"blockHash":format!("{block_hash:#x}"),"from":from,"to":to,"value":value.to_string(),
        "gasUsed":gas_used.map(|v|v.to_string()),"gasPrice":gas_price.map(|v|v.to_string()),
        "effectivePrice":effective_price.map(|v|v.to_string()),"selector":selector});
    let transaction=Transaction {
        signature,slot:Some(block),block_offset:Some(index),at:Some(at),status,summary,
        details:Some(TransactionDetails {
            fee,wallet_signed:Some(signed),programs,notes,
            error:(status==TransactionStatus::Failed).then(||"Execution failed (indexed receipt status 0); requested value and call labels do not imply a completed transfer.".into()),
            ..Default::default()
        }),
    };
    Ok(Some(Entry {
        transaction,
        block_hash,
        identity,
    }))
}
fn summary(
    native: &Value,
    wallet: &str,
    to: Option<&str>,
    value: U256,
    status: TransactionStatus,
    selector: Option<&str>,
) -> String {
    if to.is_none() || native["method"]["callType"] == "CONTRACT_CREATION" {
        return "Contract creation".into();
    }
    if native["method"]["callType"] == "NATIVE_TRANSFER" {
        if status != TransactionStatus::Success {
            return format!("Requested {} AVAX transfer", units(value, 18));
        }
        let sent = native["from"]["address"]
            .as_str()
            .is_some_and(|from| from.eq_ignore_ascii_case(wallet));
        let verb = match (sent, to.is_some_and(|to| to.eq_ignore_ascii_case(wallet))) {
            (true, true) => "Self transfer",
            (true, _) => "Sent",
            _ => "Received",
        };
        return format!("{verb} {} AVAX", units(value, 18));
    }
    if let Some(name) = native["method"]["methodName"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        return format!(
            "Call {}",
            crate::activity::display_text(name.split('(').next().unwrap_or(name), 80)
        );
    }
    match selector {
        Some("0x095ea7b3") => "Call approve".into(),
        Some("0xa9059cbb") => "Call transfer".into(),
        Some("0x23b872dd") => "Call transferFrom".into(),
        Some(s) if s != "0x" => format!("Contract call {s}"),
        _ => "Account transaction".into(),
    }
}
pub(super) fn hash(text: &str) -> Result<B256> {
    let value = B256::from_str(text).context("Invalid Glacier hash")?;
    ensure!(value != B256::ZERO, "Glacier returned a zero hash");
    Ok(value)
}
pub(super) fn address(value: &Value) -> Result<String> {
    Ok(value["address"]
        .as_str()
        .filter(|s| valid_ethereum_address(s))
        .context("Invalid Glacier address")?
        .to_ascii_lowercase())
}
pub(super) fn number(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
        .context("Invalid Glacier execution number")
}
pub(super) fn uint(value: &Value) -> Result<U256> {
    let text = value.as_str().context("Invalid Glacier integer string")?;
    ensure!(
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()),
        "Invalid Glacier unsigned integer"
    );
    U256::from_str(text).context("Glacier value exceeds uint256")
}
fn optional_uint(value: &Value, key: &str) -> Result<Option<U256>> {
    value
        .get(key)
        .filter(|v| !v.is_null())
        .map(uint)
        .transpose()
}
pub(super) fn units(value: U256, decimals: usize) -> String {
    if decimals == 0 {
        return value.to_string();
    }
    let text = format!("{value:0>width$}", width = decimals + 1);
    let split = text.len() - decimals;
    format!("{}.{}", &text[..split], &text[split..])
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}
