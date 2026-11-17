//! Validate query cursors/relations and format recorded execution data.
use crate::{
    activity::{Transaction, TransactionDetails, TransactionStatus},
    config::valid_ethereum_address,
};
use alloy_primitives::{B256, U256};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

#[derive(Clone)]
pub(super) struct BlockRef {
    pub number: u64,
    pub hash: B256,
    pub parent_hash: B256,
}
impl BlockRef {
    fn parse(value: &Value) -> Result<Self> {
        Ok(Self {
            number: quantity(&value["number"])?,
            hash: hash(&value["hash"])?,
            parent_hash: B256::from_str(
                value["parentHash"]
                    .as_str()
                    .context("Missing query parent hash")?,
            )
            .context("Invalid query parent hash")?,
        })
    }
}
pub(super) struct Page {
    pub from: BlockRef,
    pub to: BlockRef,
    pub cursor: BlockRef,
    pub transactions: Vec<Transaction>,
}
impl Page {
    pub fn parse(
        value: &Value,
        wallet: &str,
        direction: &str,
        lower: u64,
        hashes: &mut BTreeMap<u64, B256>,
    ) -> Result<Self> {
        let from = BlockRef::parse(&value["fromBlock"])?;
        let to = BlockRef::parse(&value["toBlock"])?;
        let cursor = BlockRef::parse(&value["cursorBlock"])?;
        ensure!(
            to.number == lower && from.number >= cursor.number && cursor.number >= to.number,
            "Monad query returned an inconsistent block range or cursor"
        );
        for reference in [&from, &to, &cursor] {
            remember(hashes, reference.number, reference.hash)?;
        }
        let rows = value["data"]["transactions"]
            .as_array()
            .context("Missing Monad query transactions")?;
        let blocks = value["data"]["blocks"]
            .as_array()
            .context("Missing Monad query block relations")?;
        ensure!(
            rows.len() <= 20_000 && blocks.len() <= 20_000,
            "Monad query page exceeds row limit"
        );
        let mut headers = BTreeMap::new();
        for block in blocks {
            let number = quantity(&block["number"])?;
            ensure!(
                number >= cursor.number && number <= from.number,
                "Monad block relation lies outside its query page"
            );
            let block_hash = hash(&block["hash"])?;
            remember(hashes, number, block_hash)?;
            let timestamp = quantity(&block["timestamp"])?;
            let at = Timestamp::new(i64::try_from(timestamp)?, 0)
                .ok()
                .context("Invalid Monad transaction timestamp")?;
            ensure!(
                headers.insert(number, (block_hash, at)).is_none(),
                "Duplicate Monad block relation"
            );
        }
        let mut identities = BTreeSet::new();
        let mut indexes = BTreeSet::new();
        let mut transactions = Vec::new();
        for row in rows {
            let number = quantity(&row["blockNumber"])?;
            ensure!(
                number >= cursor.number && number <= from.number,
                "Monad transaction lies outside its query page"
            );
            let (block_hash, at) = headers
                .get(&number)
                .context("Monad transaction is missing its joined block")?;
            ensure!(
                hash(&row["blockHash"])? == *block_hash,
                "Monad transaction and block relation hashes disagree"
            );
            let signature = format!("{:#x}", hash(&row["hash"])?);
            let index = u32::try_from(quantity(&row["transactionIndex"])?)
                .context("Monad transaction index exceeds u32")?;
            ensure!(
                identities.insert(signature.clone()) && indexes.insert((number, index)),
                "Duplicate Monad query transaction or position"
            );
            let from_address = address(&row["from"])?;
            let recipient = row
                .get("to")
                .context("Missing Monad transaction recipient")?;
            let to_address = if recipient.is_null() {
                None
            } else {
                Some(address(recipient)?)
            };
            let matches = match direction {
                "from" => from_address.eq_ignore_ascii_case(wallet),
                "to" => to_address
                    .as_deref()
                    .is_some_and(|to| to.eq_ignore_ascii_case(wallet)),
                _ => false,
            };
            ensure!(
                matches,
                "Monad query returned a transaction outside the requested wallet filter"
            );
            let status = match quantity(&row["status"])? {
                0 => TransactionStatus::Failed,
                1 => TransactionStatus::Success,
                _ => anyhow::bail!("Invalid Monad receipt status"),
            };
            let input = row["input"].as_str().context("Missing Monad calldata")?;
            ensure!(
                input.starts_with("0x")
                    && input.len() % 2 == 0
                    && input.len() <= 2_097_154
                    && input[2..].bytes().all(|b| b.is_ascii_hexdigit()),
                "Invalid or oversized Monad calldata"
            );
            let value = uint(&row["value"])?;
            let gas_limit = uint(&row["gas"])?;
            let gas_used = uint(&row["gasUsed"])?;
            let gas_price = uint(&row["effectiveGasPrice"])?;
            // Monad charges the gas limit, including on reverted calls.
            let fee = gas_limit
                .checked_mul(gas_price)
                .context("Monad transaction fee overflow")?;
            let signed = from_address.eq_ignore_ascii_case(wallet);
            let summary = summary(
                wallet,
                &from_address,
                to_address.as_deref(),
                input,
                value,
                status,
            );
            let mut notes = vec![
                format!("From: {from_address}"),
                format!(
                    "To: {}",
                    to_address.as_deref().unwrap_or("contract creation")
                ),
                format!(
                    "Requested top-level value: {} MON; not a net wallet balance change",
                    native(value)
                ),
                format!(
                    "Gas limit {gas_limit}; receipt gas used {gas_used}; charged price {gas_price} wei/gas. Monad charges the gas limit."
                ),
            ];
            if input.len() > 2 {
                notes.push(format!(
                    "Calldata prefix: {}{}",
                    input.chars().take(258).collect::<String>(),
                    if input.len() > 258 { "…" } else { "" }
                ));
            }
            let mut programs = to_address
                .filter(|_| input != "0x")
                .into_iter()
                .collect::<Vec<_>>();
            if let Some(created) = row.get("contractAddress").filter(|v| !v.is_null()) {
                programs.push(address(created)?);
            }
            transactions.push(Transaction {
                signature,
                slot: Some(number),
                block_offset: Some(index),
                at: Some(*at),
                status,
                summary,
                details: Some(TransactionDetails {
                    fee: Some(format!(
                        "{} MON{}", native(fee), if signed { "" } else { " (paid by sender)" }
                    )),
                    wallet_signed: Some(signed),
                    programs,
                    notes,
                    error: (status == TransactionStatus::Failed).then(|| {
                        "Execution reverted (receipt status 0x0); requested value is not a completed transfer.".into()
                    }),
                    ..Default::default()
                }),
            });
        }
        Ok(Self {
            from,
            to,
            cursor,
            transactions,
        })
    }
}
fn remember(hashes: &mut BTreeMap<u64, B256>, number: u64, hash: B256) -> Result<()> {
    if let Some(previous) = hashes.insert(number, hash) {
        ensure!(
            previous == hash,
            "Monad query pages disagree about a block hash; cached activity retained"
        );
    }
    Ok(())
}
fn hash(value: &Value) -> Result<B256> {
    let hash = B256::from_str(value.as_str().context("Missing Monad history hash")?)
        .context("Invalid Monad history hash")?;
    ensure!(hash != B256::ZERO, "Monad history returned a zero hash");
    Ok(hash)
}
fn address(value: &Value) -> Result<String> {
    Ok(value
        .as_str()
        .filter(|s| valid_ethereum_address(s))
        .context("Invalid Monad transaction address")?
        .to_ascii_lowercase())
}
fn quantity(value: &Value) -> Result<u64> {
    let value = value
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .context("Invalid Monad query quantity")?;
    u64::from_str_radix(value, 16).context("Monad query quantity exceeds u64")
}
fn uint(value: &Value) -> Result<U256> {
    let value = value
        .as_str()
        .filter(|s| {
            s.starts_with("0x") && s.len() > 2 && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
        })
        .context("Invalid Monad transaction quantity")?;
    U256::from_str(value).context("Monad transaction quantity exceeds uint256")
}
fn native(value: U256) -> String {
    let digits = format!("{value:0>19}");
    let split = digits.len() - 18;
    format!("{}.{}", &digits[..split], &digits[split..])
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}
fn summary(
    wallet: &str,
    from: &str,
    to: Option<&str>,
    input: &str,
    value: U256,
    status: TransactionStatus,
) -> String {
    if to.is_none() {
        return "Contract creation".into();
    }
    if input == "0x" {
        if status == TransactionStatus::Failed {
            return format!("Attempted MON transfer ({})", native(value));
        }
        let verb = match (
            from.eq_ignore_ascii_case(wallet),
            to.is_some_and(|to| to.eq_ignore_ascii_case(wallet)),
        ) {
            (true, true) => "Self transfer",
            (true, _) => "Sent",
            _ => "Received",
        };
        return format!("{verb} {} MON", native(value));
    }
    match input.get(..10) {
        Some("0xa9059cbb") => "Call transfer".into(),
        Some("0x095ea7b3") => "Call approve".into(),
        Some("0x23b872dd") => "Call transferFrom".into(),
        Some(selector) => format!("Contract call {selector}"),
        None => "Contract call".into(),
    }
}
