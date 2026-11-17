//! MIP-16 address-filtered history, with joined receipts and block timestamps.
mod page;
use super::Monad;
use crate::activity::Transaction;
use alloy_primitives::B256;
use anyhow::{Context, Result, bail, ensure};
use page::{BlockRef, Page};
use serde_json::json;
use std::{collections::BTreeMap, time::Duration};

#[derive(Clone)]
struct Start {
    number: u64,
    hash: B256,
}
struct Stream {
    field: &'static str,
    next: Option<Start>,
}
impl Monad {
    pub(super) async fn recent_activity(
        &self,
        wallet: &str,
        limit: usize,
    ) -> Result<Vec<Transaction>> {
        ensure!((1..=500).contains(&limit), "Invalid activity count");
        tokio::time::timeout(
            Duration::from_secs(self.history_options.timeout_seconds),
            self.collect_history(wallet, limit),
        )
        .await
        .context("Monad history timed out before completing both address filters; cached activity retained")?
    }
    async fn collect_history(&self, wallet: &str, limit: usize) -> Result<Vec<Transaction>> {
        self.history_rpc.ensure_network().await?;
        let mut streams = [
            Stream {
                field: "from",
                next: None,
            },
            Stream {
                field: "to",
                next: None,
            },
        ];
        let mut initialized = false;
        let mut hashes = BTreeMap::new();
        let mut candidates = BTreeMap::new();
        for _ in 0..self.history_options.max_pages {
            // Explore newer unscanned blocks first. Once N candidates exist,
            // neither stream needs to scan below the oldest candidate block.
            let cutoff = cutoff(&candidates, limit);
            let index = if !initialized {
                0
            } else {
                match streams
                    .iter()
                    .enumerate()
                    .filter(|(_, stream)| {
                        stream
                            .next
                            .as_ref()
                            .is_some_and(|start| cutoff.is_none_or(|lower| start.number >= lower))
                    })
                    .max_by_key(|(_, stream)| stream.next.as_ref().unwrap().number)
                    .map(|(index, _)| index)
                {
                    Some(index) => index,
                    None => return Ok(sorted(candidates, limit)),
                }
            };
            let start = streams[index].next.as_ref();
            let from = start
                .map(|s| json!(format!("0x{:x}", s.number)))
                .unwrap_or_else(|| json!("finalized"));
            let lower = cutoff.unwrap_or(0);
            let request = json!({
                "fromBlock": from,
                "toBlock": format!("0x{lower:x}"),
                "order": "desc",
                "target": format!("0x{limit:x}"),
                "filter": {streams[index].field: wallet},
                "fields": {
                    "transactions": [
                        "hash", "blockHash", "blockNumber", "transactionIndex",
                        "from", "to", "input", "value", "gas", "gasUsed",
                        "effectiveGasPrice", "status", "contractAddress"
                    ],
                    "blocks": ["number", "hash", "timestamp"]
                }
            });
            let value = self
                .history_rpc
                .rpc("eth_queryTransactions", json!([request]))
                .await
                .context(
                    "Monad activity requires a query-enabled RPC supporting eth_queryTransactions",
                )?;
            let page = Page::parse(&value, wallet, streams[index].field, lower, &mut hashes)?;
            if let Some(start) = start {
                ensure!(
                    page.from.number == start.number && page.from.hash == start.hash,
                    "Monad history changed chain at a page boundary; cached activity retained"
                );
            }
            if !initialized {
                streams[1].next = Some(Start {
                    number: page.from.number,
                    hash: page.from.hash,
                });
                initialized = true;
            }
            advance(&mut streams[index], &page.cursor, &page.to);
            for transaction in page.transactions {
                if let Some(old) =
                    candidates.insert(transaction.signature.clone(), transaction.clone())
                {
                    ensure!(
                        same_transaction(&old, &transaction),
                        "Monad history returned conflicting copies of a transaction"
                    );
                }
            }
            // A full boundary block can exceed the requested target. Retain
            // only the newest candidates; later pages cannot promote older ones.
            candidates = sorted(candidates, limit)
                .into_iter()
                .map(|t| (t.signature.clone(), t))
                .collect();
        }
        let lower = cutoff(&candidates, limit);
        if streams.iter().all(|stream| {
            stream
                .next
                .as_ref()
                .is_none_or(|start| lower.is_some_and(|lower| start.number < lower))
        }) {
            return Ok(sorted(candidates, limit));
        }
        bail!(
            "Monad history reached its {}-page limit before completing both address filters; cached activity retained",
            self.history_options.max_pages
        )
    }
}
fn advance(stream: &mut Stream, cursor: &BlockRef, end: &BlockRef) {
    stream.next = if cursor.number == end.number {
        None
    } else {
        Some(Start {
            number: cursor.number - 1,
            hash: cursor.parent_hash,
        })
    };
}
fn cutoff(candidates: &BTreeMap<String, Transaction>, limit: usize) -> Option<u64> {
    if candidates.len() < limit {
        return None;
    }
    candidates.values().filter_map(|t| t.slot).min()
}
fn sorted(candidates: BTreeMap<String, Transaction>, limit: usize) -> Vec<Transaction> {
    let mut transactions: Vec<_> = candidates.into_values().collect();
    transactions.sort_by(|a, b| {
        b.slot
            .cmp(&a.slot)
            .then_with(|| b.block_offset.cmp(&a.block_offset))
    });
    transactions.truncate(limit);
    transactions
}
fn same_transaction(a: &Transaction, b: &Transaction) -> bool {
    a.slot == b.slot
        && a.block_offset == b.block_offset
        && a.at == b.at
        && a.status == b.status
        && a.summary == b.summary
        && a.details == b.details
}
