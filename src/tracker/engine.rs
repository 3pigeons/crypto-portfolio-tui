//! Start independent workers and expose collection intent to the application.
use super::{ChainRuntime, control::Control, publication, worker::chain_worker};
use crate::model::{ChainStatus, Portfolio, collection::CollectionScope};
use anyhow::{Context, Result};
use std::{collections::BTreeSet, path::PathBuf};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

pub struct Engine {
    pub state: watch::Receiver<Portfolio>,
    control: watch::Sender<Control>,
    tasks: Vec<JoinHandle<()>>,
}
impl Drop for Engine {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
impl Engine {
    pub fn start(runtimes: Vec<ChainRuntime>, record: Option<PathBuf>) -> Result<Self> {
        let file = record
            .map(|path| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
            })
            .transpose()
            .context("Open portfolio recording")?;
        let mut portfolio = Portfolio::default();
        for runtime in &runtimes {
            portfolio
                .chains
                .insert(runtime.id.clone(), ChainStatus::default());
            portfolio
                .collection
                .wallets
                .insert(runtime.id.clone(), runtime.adapter.wallet_addresses());
            portfolio.errors.insert(
                format!("{}/initial", runtime.id),
                "Waiting for first refresh".into(),
            );
        }
        let (state_tx, state) = watch::channel(portfolio.clone());
        let (control, control_rx) = watch::channel(Control::default());
        let (event_tx, event_rx) = mpsc::channel(32);
        let mut tasks: Vec<_> = runtimes
            .into_iter()
            .map(|runtime| {
                tokio::spawn(chain_worker(runtime, event_tx.clone(), control_rx.clone()))
            })
            .collect();
        drop(event_tx);
        tasks.push(tokio::spawn(publication::publish(
            portfolio, state_tx, event_rx, control_rx, file,
        )));
        Ok(Self {
            state,
            control,
            tasks,
        })
    }
    pub fn select_scope(&self, scope: CollectionScope) {
        self.control.send_if_modified(|intent| {
            if intent.scope == scope {
                return false;
            }
            intent.scope = scope;
            true
        });
    }
    pub fn refresh_now(&self) {
        self.control
            .send_modify(|intent| intent.refresh = intent.refresh.wrapping_add(1));
    }
    /// Collect all wallets on chains still missing balances for a queued capture.
    pub fn set_snapshot_chains(&self, chains: BTreeSet<String>) {
        let snapshot = (!chains.is_empty()).then_some(chains);
        self.control.send_if_modified(|intent| {
            if intent.snapshot == snapshot {
                return false;
            }
            intent.snapshot = snapshot;
            true
        });
    }
}
