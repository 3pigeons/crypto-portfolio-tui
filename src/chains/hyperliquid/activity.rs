//! Bounded recent Core actions plus incoming/other posted ledger events.
mod parse;
mod summaries;
use super::Hyperliquid;
use crate::activity::Transaction;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;

impl Hyperliquid {
    async fn explorer(&self, body: Value) -> Result<Value> {
        let _permit = self.requests.acquire().await;
        let value = self
            .http
            .json(self.http.client.post(&self.config.explorer_url).json(&body))
            .await
            .context("HyperCore account history")?;
        ensure!(
            !value.is_null() && value.get("error").is_none(),
            "HyperCore account history returned an error"
        );
        Ok(value)
    }
    pub(super) async fn recent_activity(
        &self,
        wallet: &str,
        limit: usize,
    ) -> Result<Vec<Transaction>> {
        ensure!((1..=500).contains(&limit), "Invalid activity count");
        self.ensure_mainnet().await?;
        // Both sources share the live adapter's semaphore. No per-trade,
        // per-block, metadata or historical-price request is necessary.
        let (actions, ledger) = crate::scheduling::parallel(
            (
                "account actions",
                self.explorer(json!({"type":"userDetails","user":wallet})),
            ),
            (
                "ledger updates",
                self.info(json!({"type":"userNonFundingLedgerUpdates","user":wallet})),
            ),
        )
        .await?;
        collect(wallet, actions, ledger, limit)
    }
}
fn collect(wallet: &str, actions: Value, ledger: Value, limit: usize) -> Result<Vec<Transaction>> {
    ensure!(
        actions["type"] == "userDetails",
        "Unexpected HyperCore history response type"
    );
    let actions = actions["txs"]
        .as_array()
        .context("Missing HyperCore transactions")?;
    let ledger = ledger
        .as_array()
        .context("Invalid HyperCore ledger history")?;
    ensure!(
        actions.len() <= 10_000 && ledger.len() <= 10_000,
        "HyperCore history response exceeds safety limit"
    );
    let mut transactions = BTreeMap::new();
    for action in actions {
        let transaction = parse::action(wallet, action)?;
        if let Some(previous) =
            transactions.insert(transaction.signature.clone(), transaction.clone())
        {
            ensure!(
                previous.slot == transaction.slot
                    && previous.at == transaction.at
                    && previous.summary == transaction.summary
                    && previous.status == transaction.status
                    && previous.details == transaction.details,
                "Conflicting HyperCore transaction records"
            );
        }
    }
    for event in ledger {
        let event = parse::ledger(wallet, event)?;
        match transactions.get_mut(&event.signature) {
            Some(transaction) => merge(transaction, event),
            None => {
                transactions.insert(event.signature.clone(), event);
            }
        }
    }
    let mut transactions: Vec<_> = transactions.into_values().collect();
    transactions.sort_by(|a, b| {
        b.at.cmp(&a.at)
            .then_with(|| b.slot.cmp(&a.slot))
            .then_with(|| a.signature.cmp(&b.signature))
    });
    transactions.truncate(limit);
    Ok(transactions)
}
fn merge(transaction: &mut Transaction, mut event: Transaction) {
    let old = transaction
        .details
        .as_mut()
        .expect("Core parsers always include details");
    let new = event
        .details
        .take()
        .expect("Core parsers always include details");
    // Ledger metadata can add transfer amounts/direction, but it cannot erase
    // a failed signed action or pretend the acting account was the signer.
    if old.error.is_none() {
        transaction.summary = event.summary;
    }
    if old.fee.is_none() {
        old.fee = new.fee;
    }
    for note in new.notes {
        if !old.notes.contains(&note) {
            old.notes.push(note);
        }
    }
}
