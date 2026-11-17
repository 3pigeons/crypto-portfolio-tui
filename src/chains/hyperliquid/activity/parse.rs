//! Normalize recorded actions/events without inferring prices or fill outcomes.
use super::summaries;
use crate::{
    activity::{Transaction, TransactionDetails, TransactionStatus, display_text},
    config::valid_ethereum_address,
};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use serde_json::Value;
use sha2::{Digest, Sha256};

fn time(record: &Value) -> Result<Timestamp> {
    let millis = record["time"]
        .as_i64()
        .filter(|time| *time >= 0)
        .context("Invalid HyperCore activity timestamp")?;
    Timestamp::from_millisecond(millis)
        .ok()
        .context("HyperCore activity timestamp is out of range")
}
fn hash(record: &Value) -> Result<String> {
    let hash = record["hash"]
        .as_str()
        .context("Missing HyperCore activity hash")?;
    ensure!(
        hash.len() == 66
            && hash.starts_with("0x")
            && hash[2..].bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid HyperCore activity hash"
    );
    Ok(hash.to_ascii_lowercase())
}
fn parameters(label: &str, value: &Value) -> String {
    format!("{label}: {}", display_text(&value.to_string(), 4096))
}
pub(super) fn action(wallet: &str, record: &Value) -> Result<Transaction> {
    let signature = hash(record)?;
    ensure!(
        signature[2..].bytes().any(|b| b != b'0'),
        "Core action has no transaction hash"
    );
    let user = record["user"]
        .as_str()
        .filter(|user| valid_ethereum_address(user))
        .context("Invalid Core acting account")?;
    let action = &record["action"];
    let kind = action["type"]
        .as_str()
        .context("Missing Core action type")?;
    let error = record.get("error").context("Missing Core action result")?;
    let summary = summaries::action(wallet, user, action);
    let mut notes = vec![parameters("Action parameters", action)];
    if ["order", "twapOrder", "modify", "batchModify"].contains(&kind) {
        notes.insert(
            0,
            "Order submission result; successful submission does not imply a trade fill.".into(),
        );
    }
    if !user.eq_ignore_ascii_case(wallet) {
        notes.push(format!(
            "Acting account: {user}. This account-history row can be incoming activity."
        ));
    }
    Ok(Transaction {
        signature,
        slot: Some(
            record["block"]
                .as_u64()
                .filter(|block| *block > 0)
                .context("Missing Core execution block")?,
        ),
        block_offset: None,
        at: Some(time(record)?),
        status: if error.is_null() {
            TransactionStatus::Success
        } else {
            TransactionStatus::Failed
        },
        summary,
        details: Some(TransactionDetails {
            error: (!error.is_null()).then(|| display_text(&error.to_string(), 512)),
            notes,
            // 'user' is the account an action acted for, not signer proof.
            ..Default::default()
        }),
    })
}
pub(super) fn ledger(wallet: &str, record: &Value) -> Result<Transaction> {
    let hash = hash(record)?;
    let at = time(record)?;
    let delta = &record["delta"];
    let kind = delta["type"]
        .as_str()
        .context("Missing Core ledger event type")?;
    let missing_hash = hash[2..].bytes().all(|b| b == b'0');
    let signature = if missing_hash {
        // System/staking events can report an all-zero hash. A stable local
        // identity keeps distinct events without inventing a blockchain hash.
        let bytes = serde_json::to_vec(&serde_json::json!({"time":record["time"],"delta":delta}))?;
        format!(
            "core-event:{}",
            bs58::encode(Sha256::digest(bytes)).into_string()
        )
    } else {
        hash
    };
    let mut notes = vec![parameters("Ledger parameters", delta)];
    if missing_hash {
        notes
            .push("The Core ledger supplied no transaction hash; this is a local event ID.".into());
    }
    let fee = delta.get("fee").and_then(summaries::scalar).map(|fee| {
        let unit = delta["feeToken"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| (kind == "withdraw").then(|| "USDC".into()));
        match unit {
            Some(unit) => format!("{fee} {}", display_text(&unit, 40)),
            None => format!("{fee} (unit unspecified)"),
        }
    });
    Ok(Transaction {
        signature,
        slot: None,
        block_offset: None,
        at: Some(at),
        status: TransactionStatus::Success,
        summary: summaries::ledger(wallet, delta),
        details: Some(TransactionDetails {
            fee,
            notes,
            ..Default::default()
        }),
    })
}
