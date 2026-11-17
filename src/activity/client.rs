//! On-demand collection reuses the live adapters and their request schedulers.
use super::{ActivityData, ActivityReader, Transaction, WalletActivity, store};
use crate::{config::Config, http::Http, tracker::ChainRuntime};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

#[derive(Clone)]
pub struct ActivityClient {
    readers: BTreeMap<String, Arc<dyn ActivityReader>>,
    targets: Vec<WalletActivity>,
    pub limit: usize,
    pub cache_path: PathBuf,
}
impl ActivityClient {
    pub fn new(config: &Config, runtimes: &[ChainRuntime], cache_path: PathBuf) -> Result<Self> {
        config.activity.validate()?;
        let http = Http::new()?;
        let mut readers = BTreeMap::new();
        let mut targets = Vec::new();
        for runtime in runtimes {
            let Some(chain) = config.chains.get(&runtime.id) else {
                continue;
            };
            let Some(reader) = runtime
                .adapter
                .clone()
                .activity_reader(&config.activity, http.clone())?
            else {
                continue;
            };
            let wallets = chain.wallets();
            readers.insert(runtime.id.clone(), reader);
            targets.extend(wallets.iter().map(|wallet| WalletActivity {
                chain: runtime.id.clone(),
                wallet: wallet.address.clone(),
                label: wallet.label.clone(),
                ..Default::default()
            }));
        }
        Ok(Self {
            readers,
            targets,
            limit: config.activity.transactions_per_wallet,
            cache_path,
        })
    }
    pub fn cached(&self) -> ActivityData {
        let mut data = match store::load(&self.cache_path) {
            Ok(data) => data,
            Err(error) => ActivityData {
                cache_error: Some(format!("Activity cache: {error:#}")),
                ..Default::default()
            },
        };
        let mut wallets = BTreeMap::new();
        for target in &self.targets {
            let mut wallet = data
                .wallets
                .remove(&target.key())
                .unwrap_or_else(|| target.clone());
            wallet.chain.clone_from(&target.chain);
            wallet.wallet.clone_from(&target.wallet);
            wallet.label.clone_from(&target.label);
            wallet.transactions.truncate(self.limit);
            wallets.insert(target.key(), wallet);
        }
        data.wallets = wallets;
        data
    }
    pub async fn refresh(&self, previous: ActivityData) -> ActivityData {
        // Independent chains overlap. Wallet requests within a chain stay
        // sequential and use the native or indexed reader's own endpoint queue.
        let mut requests = Vec::with_capacity(self.readers.len());
        for (chain, reader) in &self.readers {
            requests.push(self.refresh_chain(chain, reader.as_ref(), &previous));
        }
        let updates = crate::scheduling::ordered(self.readers.len().max(1), requests).await;
        let mut data = ActivityData {
            wallets: updates.into_iter().flatten().collect(),
            cache_error: None,
        };
        let path = self.cache_path.clone();
        let saved = data.clone();
        match tokio::task::spawn_blocking(move || store::save(&path, &saved)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                data.cache_error = Some(format!("Activity cache not saved: {error:#}"))
            }
            Err(error) => data.cache_error = Some(format!("Activity cache write failed: {error}")),
        }
        data
    }
    async fn refresh_chain(
        &self,
        chain: &str,
        reader: &dyn ActivityReader,
        previous: &ActivityData,
    ) -> Vec<(String, WalletActivity)> {
        let mut updates = Vec::new();
        for target in self.targets.iter().filter(|target| target.chain == chain) {
            let mut wallet = previous
                .wallets
                .get(&target.key())
                .cloned()
                .unwrap_or_else(|| target.clone());
            let result = reader
                .recent_transactions(&target.wallet, self.limit)
                .await
                .and_then(|transactions| validate(transactions, self.limit));
            match result {
                Ok(mut transactions) => {
                    for transaction in &mut transactions {
                        let previous = wallet
                            .transactions
                            .iter()
                            .find(|old| old.signature == transaction.signature);
                        transaction.reuse_details_from(previous);
                    }
                    wallet.transactions = transactions;
                    wallet.fetched_at = Some(Timestamp::now());
                    wallet.error = None;
                }
                Err(error) => wallet.error = Some(format!("{error:#}")),
            }
            updates.push((wallet.key(), wallet));
        }
        updates
    }
    pub async fn details(&self, key: &str, signature: &str) -> Result<Transaction> {
        let target = self
            .targets
            .iter()
            .find(|t| t.key() == key)
            .context("Activity wallet is no longer configured")?;
        self.readers[&target.chain]
            .transaction_details(&target.wallet, signature)
            .await
    }
}
fn validate(mut transactions: Vec<Transaction>, limit: usize) -> Result<Vec<Transaction>> {
    ensure!(
        transactions.len() <= limit,
        "Activity response exceeds requested count"
    );
    let mut identities = BTreeSet::new();
    for transaction in &transactions {
        ensure!(
            !transaction.signature.is_empty() && identities.insert(&transaction.signature),
            "Missing or duplicate transaction identity"
        );
    }
    let has_ledger_events = transactions.iter().any(|t| t.slot.is_none());
    transactions.sort_by(|a, b| {
        if has_ledger_events {
            b.at.cmp(&a.at).then_with(|| b.slot.cmp(&a.slot))
        } else {
            b.slot
                .cmp(&a.slot)
                .then_with(|| b.block_offset.cmp(&a.block_offset))
        }
    });
    Ok(transactions)
}
