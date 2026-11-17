//! Start independent workers and expose collection intent to the application.
use super::{ChainRuntime, control::Control, publication, worker::chain_worker};
use crate::model::{
    ChainStatus, Portfolio,
    collection::{CollectionScope, SnapshotRefresh},
};
use anyhow::{Context, Result};
use std::path::PathBuf;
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
            portfolio,
            state_tx,
            event_rx,
            control.clone(),
            control_rx,
            file,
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
    /// Every chain publishes one full-wallet batch for this request, then waits.
    pub fn begin_snapshot(&self) -> u64 {
        let mut id = 0;
        self.control.send_modify(|intent| {
            intent.snapshot_sequence = intent.snapshot_sequence.wrapping_add(1);
            id = intent.snapshot_sequence;
            intent.snapshot = Some(SnapshotRefresh {
                id,
                completed: Default::default(),
            });
        });
        id
    }
    pub fn finish_snapshot(&self, id: u64) {
        self.control.send_if_modified(|intent| {
            if intent
                .snapshot
                .as_ref()
                .is_some_and(|request| request.id == id)
            {
                intent.snapshot = None;
                true
            } else {
                false
            }
        });
    }
}
