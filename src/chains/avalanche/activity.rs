//! Keyless Avalanche C-Chain activity from Ava Labs' indexed Data API.
mod transaction;
mod transfers;
use crate::activity::{ActivityReader, Transaction};
use crate::scheduling::Endpoint;
use crate::{
    config::{GlacierConfig, valid_ethereum_address},
    http::Http,
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use transaction::Entry;

#[derive(Clone)]
struct Glacier {
    http: Http,
    options: GlacierConfig,
    endpoint: Url,
    queue: Endpoint,
}
pub(crate) fn reader(
    http: Http,
    config: &crate::config::ActivityConfig,
) -> Result<Option<std::sync::Arc<dyn ActivityReader>>> {
    let options = config.glacier.clone();
    if !options.enabled {
        return Ok(None);
    }
    Ok(Some(std::sync::Arc::new(Glacier::new(http, options)?)))
}

#[async_trait::async_trait]
impl ActivityReader for Glacier {
    async fn recent_transactions(&self, wallet: &str, limit: usize) -> Result<Vec<Transaction>> {
        Glacier::recent_transactions(self, wallet, limit).await
    }
    async fn transaction_details(&self, wallet: &str, signature: &str) -> Result<Transaction> {
        Glacier::transaction_details(self, wallet, signature).await
    }
}

impl Glacier {
    pub fn new(http: Http, options: GlacierConfig) -> Result<Self> {
        let endpoint = Url::parse(&format!("{}/", options.api_url.trim_end_matches('/')))
            .context("Invalid Glacier API URL")?;
        Ok(Self {
            http,
            options,
            endpoint,
            queue: Endpoint::new(1),
        })
    }
    pub async fn recent_transactions(
        &self,
        wallet: &str,
        limit: usize,
    ) -> Result<Vec<Transaction>> {
        ensure!(
            valid_ethereum_address(wallet),
            "Invalid Avalanche activity wallet"
        );
        ensure!((1..=500).contains(&limit), "Invalid activity count");
        tokio::time::timeout(
            Duration::from_secs(self.options.timeout_seconds),
            self.collect(wallet, limit),
        )
        .await
        .context("Glacier activity timed out; cached entries retained")?
    }
    async fn collect(&self, wallet: &str, limit: usize) -> Result<Vec<Transaction>> {
        let path = format!("v2/chains/43114/addresses/{wallet}/transactions");
        let mut cursor: Option<String> = None;
        let mut cursors = BTreeSet::new();
        let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
        let mut blocks = BTreeMap::new();
        let mut oldest = None;
        for _ in 0..self.options.max_pages {
            let mut url = self.endpoint.join(&path)?;
            url.query_pairs_mut()
                .append_pair("pageSize", &limit.min(100).to_string())
                .append_pair("sortOrder", "desc")
                .append_pair("filterSpamTokens", "false");
            if let Some(cursor) = &cursor {
                url.query_pairs_mut().append_pair("pageToken", cursor);
            }
            let page = self.get(url).await?;
            let rows = page["transactions"]
                .as_array()
                .context("Missing Glacier activity transactions")?;
            ensure!(rows.len() <= 100, "Glacier activity page exceeds row limit");
            for row in rows {
                let Some(entry) = transaction::parse(row, wallet)? else {
                    continue;
                };
                let tx = &entry.transaction;
                let block = tx.slot.context("Glacier execution block is missing")?;
                if let Some(previous) = blocks.insert(block, entry.block_hash) {
                    ensure!(
                        previous == entry.block_hash,
                        "Glacier pages disagree about a block hash"
                    );
                }
                if let Some(previous) = entries.get_mut(&tx.signature) {
                    previous.merge(entry)?;
                    continue;
                }
                let order = (tx.slot, tx.block_offset);
                ensure!(
                    oldest.is_none_or(|last| order <= last),
                    "Glacier activity is not in newest execution order"
                );
                oldest = Some(order);
                entries.insert(tx.signature.clone(), entry);
            }
            // Glacier omits nextPageToken on exhausted lists. A short or empty
            // page with a token still needs continuation, not a zero result.
            let next = match page.get("nextPageToken") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(s)) if s.is_empty() => None,
                Some(serde_json::Value::String(s)) if s.len() <= 8192 => Some(s.clone()),
                _ => bail!("Invalid Glacier pagination token"),
            };
            if entries.len() >= limit || next.is_none() {
                let mut rows: Vec<_> = entries
                    .into_values()
                    .map(|entry| entry.transaction)
                    .collect();
                rows.sort_by(|a, b| {
                    b.slot
                        .cmp(&a.slot)
                        .then_with(|| b.block_offset.cmp(&a.block_offset))
                });
                rows.truncate(limit);
                return Ok(rows);
            }
            let next = next.unwrap();
            ensure!(
                cursors.insert(next.clone()),
                "Glacier pagination did not advance; cached entries retained"
            );
            cursor = Some(next);
        }
        bail!(
            "Glacier activity reached its {}-page limit; cached entries retained",
            self.options.max_pages
        )
    }
    pub async fn transaction_details(&self, wallet: &str, signature: &str) -> Result<Transaction> {
        ensure!(
            valid_ethereum_address(wallet),
            "Invalid Avalanche activity wallet"
        );
        transaction::hash(signature)?;
        let url = self
            .endpoint
            .join(&format!("v1/chains/43114/transactions/{signature}"))?;
        let row = self.get(url).await?;
        let entry =
            transaction::parse(&row, wallet)?.context("Glacier transaction is not executed yet")?;
        ensure!(
            entry.transaction.signature.eq_ignore_ascii_case(signature),
            "Glacier returned a different transaction"
        );
        Ok(entry.transaction)
    }
    async fn get(&self, url: Url) -> Result<serde_json::Value> {
        // Keep list/detail requests serial through retries and body reads.
        let _guard = self.queue.acquire().await;
        self.http
            .json(self.http.client.get(url))
            .await
            .context("Glacier activity request failed")
    }
}
