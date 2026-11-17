//! Esplora's indexed counters provide one complete address summary. Amounts
//! are integer satoshis; pending spends can exceed pending incoming funds.
use super::Bitcoin;
use crate::config::bitcoin::canonical_address;
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use serde::Deserialize;

pub(super) const MAX_MONEY: i128 = 21_000_000 * 100_000_000;

#[derive(Deserialize)]
struct Stats {
    tx_count: u64,
    funded_txo_count: u64,
    funded_txo_sum: u64,
    spent_txo_count: u64,
    spent_txo_sum: u64,
}

#[derive(Deserialize)]
struct AddressSummary {
    address: String,
    chain_stats: Stats,
    mempool_stats: Stats,
}

pub(super) struct Balance {
    pub confirmed: i128,
    pub pending: i128,
    pub total: i128,
    pub observed: Timestamp,
}

impl Bitcoin {
    pub(super) async fn ensure_network(&self) -> Result<()> {
        self.network
            .get_or_try_init(|| async {
                let genesis =
                    bitcoin::blockdata::constants::genesis_block(bitcoin::Network::Bitcoin)
                        .block_hash()
                        .to_string();
                let policy = self.requests.request("network identity", None);
                let value = self
                    .http
                    .json_with_policy(
                        self.http.client.get(format!(
                            "{}/block/{genesis}",
                            self.config.api_url.trim_end_matches('/')
                        )),
                        Some(&policy),
                    )
                    .await
                    .context("Bitcoin network identity")?;
                ensure!(
                    value["id"].as_str() == Some(genesis.as_str())
                        && value["height"].as_u64() == Some(0),
                    "Bitcoin API did not identify mainnet genesis"
                );
                Ok::<_, anyhow::Error>(())
            })
            .await?;
        Ok(())
    }

    pub(super) async fn address_balance(&self, owner: &str) -> Result<Balance> {
        let policy = self.requests.request("address balance", None);
        let value = self
            .http
            .json_with_policy(
                self.http.client.get(format!(
                    "{}/address/{owner}",
                    self.config.api_url.trim_end_matches('/')
                )),
                Some(&policy),
            )
            .await
            .context("Bitcoin address summary")?;
        let observed = Timestamp::now();
        let summary: AddressSummary =
            serde_json::from_value(value).context("Invalid Bitcoin address summary")?;
        ensure!(
            canonical_address(&summary.address)? == owner,
            "Bitcoin summary returned another address"
        );
        let chain = summary.chain_stats;
        ensure!(
            chain.spent_txo_count <= chain.funded_txo_count,
            "Bitcoin confirmed output counts are inconsistent"
        );
        ensure!(
            chain.tx_count > 0
                || (chain.funded_txo_count == 0
                    && chain.spent_txo_count == 0
                    && chain.funded_txo_sum == 0
                    && chain.spent_txo_sum == 0),
            "Bitcoin confirmed transaction count is inconsistent"
        );
        let confirmed = i128::from(
            chain
                .funded_txo_sum
                .checked_sub(chain.spent_txo_sum)
                .context("Bitcoin confirmed spending exceeds funding")?,
        );
        let mempool = summary.mempool_stats;
        ensure!(
            mempool.tx_count > 0
                || (mempool.funded_txo_count == 0
                    && mempool.spent_txo_count == 0
                    && mempool.funded_txo_sum == 0
                    && mempool.spent_txo_sum == 0),
            "Bitcoin mempool transaction count is inconsistent"
        );
        let pending = i128::from(mempool.funded_txo_sum) - i128::from(mempool.spent_txo_sum);
        let total = confirmed + pending;
        ensure!(
            (0..=MAX_MONEY).contains(&confirmed) && (0..=MAX_MONEY).contains(&total),
            "Bitcoin balance is outside the possible supply"
        );
        Ok(Balance {
            confirmed,
            pending,
            total,
            observed,
        })
    }
}
