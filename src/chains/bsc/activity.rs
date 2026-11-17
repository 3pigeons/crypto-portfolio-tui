//! BSC direct transactions from Binplorer's documented shared freekey.
mod transaction;
use crate::activity::{ActivityReader, Transaction};
use crate::{
    config::{BinplorerConfig, valid_ethereum_address},
    http::Http,
};
use anyhow::{Context, Result, ensure};
use reqwest::Url;
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};

#[derive(Clone)]
struct Binplorer {
    http: Http,
    options: BinplorerConfig,
    endpoint: Url,
    policy: crate::scheduling::Endpoint,
}
pub(crate) fn reader(
    http: Http,
    config: &crate::config::ActivityConfig,
) -> Result<Option<std::sync::Arc<dyn ActivityReader>>> {
    let options = config.binplorer.clone();
    if !options.enabled {
        return Ok(None);
    }
    Ok(Some(std::sync::Arc::new(Binplorer::new(http, options)?)))
}

#[async_trait::async_trait]
impl ActivityReader for Binplorer {
    async fn recent_transactions(&self, wallet: &str, limit: usize) -> Result<Vec<Transaction>> {
        Binplorer::recent_transactions(self, wallet, limit).await
    }
    async fn transaction_details(&self, wallet: &str, signature: &str) -> Result<Transaction> {
        Binplorer::transaction_details(self, wallet, signature).await
    }
}

impl Binplorer {
    pub fn new(http: Http, options: BinplorerConfig) -> Result<Self> {
        let endpoint = Url::parse(&format!("{}/", options.api_url.trim_end_matches('/')))
            .context("Invalid Binplorer API URL")?;
        let policy = http.provider_policy(&options.api_url, "binplorer", || {
            crate::scheduling::Endpoint::new(1)
        })?;
        Ok(Self {
            http,
            options,
            endpoint,
            policy,
        })
    }
    pub async fn recent_transactions(
        &self,
        wallet: &str,
        limit: usize,
    ) -> Result<Vec<Transaction>> {
        ensure!(
            valid_ethereum_address(wallet),
            "Invalid BSC activity wallet"
        );
        ensure!(
            (1..=100).contains(&limit),
            "Binplorer freekey supports 1–100 activity entries per wallet; lower activity.transactions_per_wallet"
        );
        tokio::time::timeout(
            Duration::from_secs(self.options.timeout_seconds),
            self.list(wallet, limit),
        )
        .await
        .context("Binplorer activity timed out waiting for its request budget or response; cached entries retained")?
    }
    async fn list(&self, wallet: &str, limit: usize) -> Result<Vec<Transaction>> {
        let mut url = self
            .endpoint
            .join(&format!("getAddressTransactions/{wallet}"))?;
        url.query_pairs_mut()
            .append_pair("limit", &limit.to_string())
            .append_pair("showZeroValues", "true");
        let page = self.get(url).await?;
        let rows = page
            .as_array()
            .context("Missing Binplorer transaction list")?;
        ensure!(
            rows.len() <= limit,
            "Binplorer returned more transactions than requested"
        );
        let mut unique: BTreeMap<String, Transaction> = BTreeMap::new();
        let mut output = Vec::new();
        let mut last_time = None;
        for row in rows {
            let tx = transaction::parse(row, wallet, false)?;
            ensure!(
                last_time.is_none_or(|at| tx.at <= at),
                "Binplorer activity is not in newest timestamp order"
            );
            last_time = Some(tx.at);
            if let Some(old) = unique.get(&tx.signature) {
                ensure!(
                    old.at == tx.at
                        && old.status == tx.status
                        && old.summary == tx.summary
                        && old.details == tx.details,
                    "Conflicting Binplorer transaction copies"
                );
                continue;
            }
            unique.insert(tx.signature.clone(), tx.clone());
            output.push(tx);
        }
        ensure!(
            output.len() == rows.len() || rows.len() < limit,
            "Binplorer returned duplicate rows at its result limit; a complete recent list is unavailable"
        );
        Ok(output)
    }
    pub async fn transaction_details(&self, wallet: &str, signature: &str) -> Result<Transaction> {
        ensure!(
            valid_ethereum_address(wallet),
            "Invalid BSC activity wallet"
        );
        transaction::hash(signature)?;
        tokio::time::timeout(Duration::from_secs(self.options.timeout_seconds), async {
            let row = self
                .get(self.endpoint.join(&format!("getTxInfo/{signature}"))?)
                .await?;
            let tx = transaction::parse(&row, wallet, true)?;
            ensure!(
                tx.signature.eq_ignore_ascii_case(signature),
                "Binplorer returned a different transaction"
            );
            Ok(tx)
        })
        .await
        .context("Binplorer details timed out waiting for its request budget or response")?
    }
    async fn get(&self, mut url: Url) -> Result<Value> {
        url.query_pairs_mut().append_pair("apiKey", "freekey");
        let policy = self.policy.request("binplorer", None);
        let value = self
            .http
            .json_with_policy(self.http.client.get(url), Some(&policy))
            .await
            .context("Binplorer activity request failed")?;
        if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
            // Provider text can include credential URLs; report only the code.
            anyhow::bail!(
                "Binplorer API error code {}",
                error["code"]
                    .as_u64()
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "unknown".into())
            );
        }
        Ok(value)
    }
}
