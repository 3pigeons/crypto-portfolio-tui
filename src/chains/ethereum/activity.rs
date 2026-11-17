//! Indexed Ethereum account transactions. No balance RPCs, block scans or price reads.
mod transaction;
use crate::activity::{ActivityReader, Transaction};
use crate::scheduling::Endpoint;
use crate::{
    config::{BlockscoutConfig, valid_ethereum_address},
    http::Http,
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    Url,
    header::{AUTHORIZATION, HeaderValue},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

#[derive(Clone)]
struct Blockscout {
    http: Http,
    options: BlockscoutConfig,
    // Resolved locally; environment values never enter config Debug or the cache.
    endpoint: Url,
    authorization: Option<HeaderValue>,
    queue: Endpoint,
}
pub(crate) fn reader(
    http: Http,
    config: &crate::config::ActivityConfig,
) -> Result<Option<std::sync::Arc<dyn ActivityReader>>> {
    let options = config
        .blockscout
        .get("ethereum")
        .cloned()
        .unwrap_or_default();
    if !options.enabled {
        return Ok(None);
    }
    Ok(Some(std::sync::Arc::new(Blockscout::new(http, options)?)))
}

#[async_trait::async_trait]
impl ActivityReader for Blockscout {
    async fn recent_transactions(&self, wallet: &str, limit: usize) -> Result<Vec<Transaction>> {
        Blockscout::recent_transactions(self, wallet, limit).await
    }
    async fn transaction_details(&self, wallet: &str, signature: &str) -> Result<Transaction> {
        Blockscout::transaction_details(self, wallet, signature).await
    }
}

impl Blockscout {
    pub fn new(http: Http, options: BlockscoutConfig) -> Result<Self> {
        let authorization = authorization(options.api_key_env.as_deref())?;
        let base = options
            .api_url
            .as_deref()
            .unwrap_or(if authorization.is_some() {
                "https://api.blockscout.com/1/api/v2"
            } else {
                "https://eth.blockscout.com/api/v2"
            });
        let endpoint = Url::parse(&format!("{}/", base.trim_end_matches('/')))
            .context("Invalid Blockscout API URL")?;
        Ok(Self {
            http,
            options,
            endpoint,
            authorization,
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
            "Invalid EVM activity wallet"
        );
        ensure!((1..=500).contains(&limit), "Invalid activity count");
        tokio::time::timeout(
            Duration::from_secs(self.options.timeout_seconds),
            self.collect(wallet, limit),
        )
        .await
        .context("Blockscout activity timed out; cached entries retained")?
    }
    async fn collect(&self, wallet: &str, limit: usize) -> Result<Vec<Transaction>> {
        let path = format!("addresses/{wallet}/transactions");
        let mut cursor = BTreeMap::new();
        let mut cursors = BTreeSet::new();
        let mut transactions: BTreeMap<String, Transaction> = BTreeMap::new();
        let mut oldest = None;
        for _ in 0..self.options.max_pages {
            let page = self.get(&path, &cursor).await?;
            let rows = page["items"]
                .as_array()
                .context("Missing Blockscout activity items")?;
            ensure!(
                rows.len() <= 1000,
                "Blockscout activity page exceeds row limit"
            );
            for row in rows {
                let Some(tx) = transaction::parse(row, wallet, "ETH")? else {
                    continue;
                };
                let order = (tx.slot, tx.block_offset);
                if let Some(old) = transactions.get(&tx.signature) {
                    ensure!(
                        old.slot == tx.slot
                            && old.block_offset == tx.block_offset
                            && old.status == tx.status
                            && old.at == tx.at,
                        "Conflicting Blockscout transaction copies"
                    );
                    continue;
                }
                ensure!(
                    oldest.is_none_or(|last| order <= last),
                    "Blockscout activity is not in newest execution order"
                );
                oldest = Some(order);
                transactions.insert(tx.signature.clone(), tx);
            }
            let next = page
                .get("next_page_params")
                .context("Missing Blockscout pagination state")?;
            if transactions.len() >= limit || next.is_null() {
                let mut rows: Vec<_> = transactions.into_values().collect();
                rows.sort_by(|a, b| {
                    b.slot
                        .cmp(&a.slot)
                        .then_with(|| b.block_offset.cmp(&a.block_offset))
                });
                rows.truncate(limit);
                return Ok(rows);
            }
            cursor = pagination(next)?;
            ensure!(
                cursors.insert(cursor.clone()),
                "Blockscout pagination did not advance; cached entries retained"
            );
        }
        bail!(
            "Blockscout activity reached its {}-page limit; cached entries retained",
            self.options.max_pages
        )
    }
    pub async fn transaction_details(&self, wallet: &str, signature: &str) -> Result<Transaction> {
        transaction::hash(signature)?;
        let row = self
            .get(&format!("transactions/{signature}"), &BTreeMap::new())
            .await?;
        ensure!(
            row["hash"]
                .as_str()
                .is_some_and(|hash| hash.eq_ignore_ascii_case(signature)),
            "Blockscout returned a different transaction"
        );
        transaction::parse(&row, wallet, "ETH")?.context("Blockscout transaction is still pending")
    }
    async fn get(&self, path: &str, cursor: &BTreeMap<String, String>) -> Result<Value> {
        let mut url = self
            .endpoint
            .join(path)
            .context("Invalid Blockscout request path")?;
        if path.starts_with("addresses/") {
            url.query_pairs_mut()
                .append_pair("sort", "block_number")
                .append_pair("order", "desc")
                .extend_pairs(cursor);
        }
        // History refreshes and detail lookups share the Ethereum endpoint.
        // Hold the queue through retries and response-body reads.
        let _guard = self.queue.acquire().await;
        let mut request = self.http.client.get(url);
        if let Some(authorization) = &self.authorization {
            request = request.header(AUTHORIZATION, authorization.clone());
        }
        self.http.json(request).await.context(
            "Blockscout activity request failed; check explorer access or configure an API key",
        )
    }
}
fn authorization(name: Option<&str>) -> Result<Option<HeaderValue>> {
    let Some(name) = name else { return Ok(None) };
    match std::env::var(name) {
        Ok(key) => {
            ensure!(
                !key.trim().is_empty(),
                "Blockscout API key environment variable is empty"
            );
            let mut value = HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|_| anyhow::anyhow!("Invalid Blockscout API key header"))?;
            value.set_sensitive(true);
            Ok(Some(value))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => bail!("Blockscout API key environment variable is not valid Unicode"),
    }
}
fn pagination(value: &Value) -> Result<BTreeMap<String, String>> {
    let values = value
        .as_object()
        .context("Invalid Blockscout pagination state")?;
    ensure!(
        !values.is_empty() && values.len() <= 8,
        "Invalid Blockscout pagination cursor"
    );
    values
        .iter()
        .map(|(key, value)| {
            ensure!(
                matches!(
                    key.as_str(),
                    "block_number"
                        | "index"
                        | "inserted_at"
                        | "hash"
                        | "value"
                        | "fee"
                        | "items_count"
                ),
                "Unexpected Blockscout pagination field"
            );
            let value = match value {
                Value::String(s) if s.len() <= 512 => s.clone(),
                Value::Number(n) if n.as_u64().is_some() => n.to_string(),
                Value::Null => String::new(),
                _ => bail!("Invalid Blockscout pagination value"),
            };
            Ok((key.clone(), value))
        })
        .collect()
}
