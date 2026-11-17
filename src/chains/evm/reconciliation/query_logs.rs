//! Monad's MIP-16 log pages feed the ordinary wallet-event decoder. Quantities
//! still come from the separate hash-pinned contract reads.
use super::{Evm, topic_address};
use crate::chains::evm::rpc::{Block, quantity};
use alloy_primitives::B256;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

const MAX_PAGES: usize = 32;
const MAX_LOGS: usize = 100_000;

struct BlockRef {
    number: u64,
    hash: B256,
    parent: B256,
}
impl BlockRef {
    fn parse(value: &Value) -> Result<Self> {
        let number = quantity(&value["number"])?;
        let hash = hash(&value["hash"])?;
        let parent = B256::from_str(
            value["parentHash"]
                .as_str()
                .context("Missing log-query parent hash")?,
        )?;
        ensure!(
            number == 0 || parent != B256::ZERO,
            "Missing log-query parent hash"
        );
        Ok(Self {
            number,
            hash,
            parent,
        })
    }
    fn remember(&self, hashes: &mut BTreeMap<u64, B256>) -> Result<()> {
        remember(hashes, self.number, self.hash)?;
        if self.number > 0 {
            remember(hashes, self.number - 1, self.parent)?;
        }
        Ok(())
    }
}

impl Evm {
    pub(super) async fn query_wallet_logs(
        &self,
        from: u64,
        block: &Block,
        topics: &Value,
        previous_hash: B256,
    ) -> Result<Vec<Value>> {
        self.query_wallet_log_pages(from, block, topics, previous_hash)
            .await
    }

    async fn query_wallet_log_pages(
        &self,
        mut from: u64,
        block: &Block,
        topics: &Value,
        mut previous_hash: B256,
    ) -> Result<Vec<Value>> {
        let mut output = Vec::new();
        let mut hashes = BTreeMap::new();
        let mut identities = BTreeSet::new();
        let mut last = None;
        for _ in 0..MAX_PAGES {
            let filter = json!({"topics":topics});
            let value = self
                .rpc(
                    "eth_queryLogs",
                    json!([{
                        "fromBlock":format!("0x{from:x}"), "toBlock":format!("0x{:x}",block.number),
                        "order":"asc", "filter":filter,
                        "fields":{"logs":["address","blockNumber","blockHash","transactionHash",
                            "transactionIndex","logIndex","topics","data","removed"]}
                    }]),
                )
                .await?;
            let start = BlockRef::parse(&value["fromBlock"])?;
            let end = BlockRef::parse(&value["toBlock"])?;
            let cursor = BlockRef::parse(&value["cursorBlock"])?;
            ensure!(
                start.number == from
                    && end.number == block.number
                    && (from..=block.number).contains(&cursor.number),
                "Monad log query returned an inconsistent range/cursor"
            );
            ensure!(
                start.parent == previous_hash,
                "Monad log query changed chain at a page boundary"
            );
            ensure!(
                end.hash == block.hash,
                "Monad log query does not match the snapshot block hash"
            );
            for reference in [&start, &end, &cursor] {
                reference.remember(&mut hashes)?;
            }
            let logs = value["data"]["logs"]
                .as_array()
                .context("Missing Monad query logs")?;
            ensure!(
                logs.len() <= MAX_LOGS - output.len(),
                "Monad log query exceeds log limit"
            );
            for log in logs {
                let number = quantity(&log["blockNumber"])?;
                let index = quantity(&log["logIndex"])?;
                ensure!(
                    (from..=cursor.number).contains(&number),
                    "Monad query log lies outside its page"
                );
                ensure!(
                    last.is_none_or(|position| (number, index) > position)
                        && identities.insert((number, index)),
                    "Duplicate or out-of-order Monad query log"
                );
                last = Some((number, index));
                remember(&mut hashes, number, hash(&log["blockHash"])?)?;
                hash(&log["transactionHash"])?;
                quantity(&log["transactionIndex"])?;
                log["address"]
                    .as_str()
                    .context("Missing Monad query log address")?
                    .parse::<alloy_primitives::Address>()?;
                ensure!(
                    log["removed"] == false,
                    "Removed or incomplete Monad query log"
                );
                let data = log["data"]
                    .as_str()
                    .context("Missing Monad query log data")?;
                ensure!(
                    data.starts_with("0x")
                        && data.len() % 2 == 0
                        && data[2..].bytes().all(|byte| byte.is_ascii_hexdigit()),
                    "Invalid Monad query log data"
                );
                validate_topics(log, topics)?;
                output.push(log.clone());
            }
            if cursor.number == block.number {
                return Ok(output);
            }
            // A short or empty page can still have more blocks. Only the
            // explicit cursor controls progress, including empty-budget pages.
            from = cursor.number + 1;
            previous_hash = cursor.hash;
        }
        anyhow::bail!("Monad log query exceeded {MAX_PAGES} pages before completing the range")
    }
}

fn hash(value: &Value) -> Result<B256> {
    let hash = B256::from_str(value.as_str().context("Missing log-query hash")?)?;
    ensure!(hash != B256::ZERO, "Zero log-query hash");
    Ok(hash)
}
fn remember(hashes: &mut BTreeMap<u64, B256>, number: u64, hash: B256) -> Result<()> {
    ensure!(
        hashes
            .insert(number, hash)
            .is_none_or(|previous| previous == hash),
        "Inconsistent Monad log-query block hashes"
    );
    Ok(())
}
fn validate_topics(log: &Value, filter: &Value) -> Result<()> {
    let topics = log["topics"]
        .as_array()
        .context("Missing Monad query log topics")?;
    ensure!(topics.len() <= 4, "Too many Monad query log topics");
    let topics = topics
        .iter()
        .map(|topic| {
            B256::from_str(topic.as_str().context("Invalid Monad query log topic")?)
                .map_err(anyhow::Error::from)
        })
        .collect::<Result<Vec<_>>>()?;
    for (index, expected) in filter
        .as_array()
        .context("Invalid log-query topic filter")?
        .iter()
        .enumerate()
    {
        let Some(actual) = topics.get(index) else {
            anyhow::bail!("Monad query log lacks a filtered topic")
        };
        let matches = if expected.is_null() {
            true
        } else if let Some(options) = expected.as_array() {
            options.iter().any(|v| {
                v.as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&format!("{actual:#x}")))
            })
        } else {
            expected
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&format!("{actual:#x}")))
        };
        ensure!(
            matches,
            "Monad query log does not match its requested topics"
        );
    }
    // Current owner filters use indexed address words at position 1 or 2.
    // Keep their padding rules identical to the shared event decoder.
    let position = if filter[1].is_null() { 2 } else { 1 };
    topic_address(&log["topics"][position])?;
    Ok(())
}
