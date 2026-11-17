//! Account-reference history, including incoming and failed transactions.
use super::Solana;
use crate::activity::{Transaction, TransactionDetails, TransactionStatus, display_text};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, str::FromStr};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignatureRecord {
    signature: String,
    slot: u64,
    block_time: Option<i64>,
    err: Value,
    memo: Option<String>,
}
fn valid_signature(signature: &str) -> Result<()> {
    ensure!(
        bs58::decode(signature)
            .into_vec()
            .is_ok_and(|b| b.len() == 64),
        "Invalid Solana transaction signature"
    );
    Ok(())
}
impl Solana {
    pub(super) async fn recent_activity(
        &self,
        wallet: &str,
        limit: usize,
    ) -> Result<Vec<Transaction>> {
        ensure!((1..=500).contains(&limit), "Invalid activity count");
        let value = self
            .rpc(
                "getSignaturesForAddress",
                json!([wallet, {"limit":limit,"commitment":self.config.commitment}]),
            )
            .await?;
        let records: Vec<SignatureRecord> =
            serde_json::from_value(value).context("Invalid Solana account history")?;
        records
            .into_iter()
            .map(|record| {
                valid_signature(&record.signature)?;
                Ok(Transaction {
                    signature: record.signature,
                    slot: Some(record.slot),
                    block_offset: None,
                    at: record
                        .block_time
                        .and_then(|time| Timestamp::new(time, 0).ok()),
                    status: if record.err.is_null() {
                        TransactionStatus::Success
                    } else {
                        TransactionStatus::Failed
                    },
                    summary: record
                        .memo
                        .map(|memo| display_text(&memo, 160))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "Transaction".into()),
                    details: None,
                })
            })
            .collect()
    }
    pub(super) async fn activity_details(
        &self,
        wallet: &str,
        signature: &str,
    ) -> Result<Transaction> {
        valid_signature(signature)?;
        let value = self.rpc("getTransaction", json!([signature, {"encoding":"jsonParsed","commitment":self.config.commitment,"maxSupportedTransactionVersion":1}])).await?;
        parse_details(wallet, signature, &value)
    }
}
fn parse_details(wallet: &str, signature: &str, value: &Value) -> Result<Transaction> {
    ensure!(
        !value.is_null(),
        "Transaction details are unavailable from this RPC"
    );
    let slot = value["slot"]
        .as_u64()
        .context("Transaction is missing its slot")?;
    let transaction = &value["transaction"];
    ensure!(
        transaction["signatures"]
            .as_array()
            .is_some_and(|items| items.iter().any(|s| s.as_str() == Some(signature))),
        "RPC returned a different transaction"
    );
    let accounts = transaction["message"]["accountKeys"]
        .as_array()
        .context("Missing transaction account keys")?;
    let index = accounts
        .iter()
        .position(|key| key["pubkey"].as_str() == Some(wallet))
        .context("Transaction does not reference this wallet")?;
    let meta = &value["meta"];
    let error = meta
        .get("err")
        .filter(|v| !v.is_null())
        .map(|v| display_text(&v.to_string(), 512));
    let status = if meta.is_null() || meta.get("err").is_none() {
        TransactionStatus::Unknown
    } else if error.is_some() {
        TransactionStatus::Failed
    } else {
        TransactionStatus::Success
    };
    let mut details = TransactionDetails {
        fee: meta["fee"].as_u64().map(|fee| {
            format!(
                "{} SOL",
                Decimal::from(fee) / Decimal::from(1_000_000_000u64)
            )
        }),
        wallet_signed: accounts[index]["signer"].as_bool(),
        error,
        ..Default::default()
    };
    if let Some(instructions) = transaction["message"]["instructions"].as_array() {
        for instruction in instructions {
            if let Some(program) = instruction["programId"].as_str()
                && !details.programs.iter().any(|p| p == program)
            {
                details.programs.push(display_text(program, 100));
            }
        }
    }
    // Pre/post values are authoritative execution deltas. They do not pretend
    // to classify swaps or distinguish native rent/fees from a transfer.
    if let (Some(pre), Some(post)) = (
        meta["preBalances"][index].as_u64(),
        meta["postBalances"][index].as_u64(),
    ) {
        let delta = (Decimal::from(post) - Decimal::from(pre)) / Decimal::from(1_000_000_000u64);
        if !delta.is_zero() {
            details
                .balance_changes
                .push(format!("{:+} SOL (includes fees/rent)", delta.normalize()));
        }
    }
    let mut tokens: BTreeMap<String, Decimal> = BTreeMap::new();
    for (field, sign) in [
        ("preTokenBalances", -Decimal::ONE),
        ("postTokenBalances", Decimal::ONE),
    ] {
        if let Some(balances) = meta[field].as_array() {
            for balance in balances
                .iter()
                .filter(|b| b["owner"].as_str() == Some(wallet))
            {
                let Some(mint) = balance["mint"].as_str() else {
                    continue;
                };
                let Some(raw) = balance["uiTokenAmount"]["amount"].as_str() else {
                    continue;
                };
                let Some(decimals) = balance["uiTokenAmount"]["decimals"]
                    .as_u64()
                    .filter(|d| *d <= 28)
                else {
                    continue;
                };
                let amount = Decimal::from_str(raw).context("Invalid transaction token amount")?
                    / Decimal::from_str(&format!("1{}", "0".repeat(decimals as usize)))?;
                *tokens.entry(mint.into()).or_default() += sign * amount;
            }
        }
    }
    for (mint, delta) in tokens.into_iter().filter(|(_, delta)| !delta.is_zero()) {
        details
            .balance_changes
            .push(format!("{:+} · mint {mint}", delta.normalize()));
    }
    Ok(Transaction {
        signature: signature.into(),
        slot: Some(slot),
        block_offset: None,
        at: value["blockTime"]
            .as_i64()
            .and_then(|time| Timestamp::new(time, 0).ok()),
        status,
        summary: "Transaction".into(),
        details: Some(details),
    })
}
