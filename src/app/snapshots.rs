//! Queue, cancel and persist a capture without blocking the UI event loop.
use crate::{
    model::Portfolio,
    snapshots::{SavedSnapshot, SnapshotStore},
    tracker::Engine,
    ui::View,
};
use anyhow::Result;
use std::path::PathBuf;
use tokio::task::JoinHandle;

struct SnapshotReceipt {
    path: PathBuf,
}

fn write_live_snapshot(store: SnapshotStore, snapshot: SavedSnapshot) -> Result<SnapshotReceipt> {
    let path = store.save(snapshot)?;
    Ok(SnapshotReceipt { path })
}

#[derive(Default)]
pub(super) struct SnapshotCapture {
    pending: bool,
    writing: Option<JoinHandle<Result<SnapshotReceipt>>>,
}
impl SnapshotCapture {
    pub fn request(
        &mut self,
        view: &mut View,
        demo: bool,
        engine: Option<&Engine>,
        store: &SnapshotStore,
    ) {
        if demo {
            view.show_snapshot_notice(
                "Demo data is not saved to your historical archive.".into(),
                true,
            );
        } else if view.historical.offline {
            view.show_snapshot_notice(
                "This view is offline. Start live tracking or use --snapshot to capture new data."
                    .into(),
                true,
            );
        } else if self.writing.is_some() {
            view.show_snapshot_notice("A snapshot is already being saved.".into(), false);
        } else if self.pending {
            if let Some(engine) = engine {
                engine.set_snapshot_chains(Default::default());
            }
            self.pending = false;
            view.show_snapshot_notice("Snapshot request cancelled.".into(), false);
        } else if let Some(engine) = engine {
            self.capture_or_queue(view, &engine.state.borrow(), store, engine);
        }
    }

    fn capture_or_queue(
        &mut self,
        view: &mut View,
        state: &Portfolio,
        store: &SnapshotStore,
        engine: &Engine,
    ) {
        let waiting = state.chains_without_balances();
        if !waiting.is_empty() {
            let error = state.errors.iter().find_map(|(key, message)| {
                let (chain, source) = key.split_once('/')?;
                (source != "initial" && waiting.contains(chain))
                    .then(|| format!("{chain} · {message}"))
            });
            let warning = error.is_some();
            let detail = error.unwrap_or_else(|| {
                let names = waiting.iter().map(String::as_str).collect::<Vec<_>>();
                format!("Waiting for {}", names.join(", "))
            });
            let chains = state.chains.len();
            view.show_snapshot_notice(
                format!(
                    "Snapshot queued · {} of {chains} chains ready · s: cancel\n{detail}",
                    chains - waiting.len()
                ),
                warning,
            );
            engine.set_snapshot_chains(waiting);
            self.pending = true;
            return;
        }

        if self.pending {
            engine.set_snapshot_chains(Default::default());
            self.pending = false;
        }
        match SavedSnapshot::capture(state, None, jiff::Timestamp::now()) {
            Ok(snapshot) => {
                let destination = store.clone();
                self.writing = Some(tokio::task::spawn_blocking(move || {
                    write_live_snapshot(destination, snapshot)
                }));
                view.show_snapshot_notice("Saving the latest portfolio balances…".into(), false);
            }
            Err(error) => view.show_snapshot_notice(format!("Snapshot failed: {error:#}"), true),
        }
    }

    pub async fn poll(
        &mut self,
        view: &mut View,
        state: &Portfolio,
        store: &SnapshotStore,
        engine: Option<&Engine>,
    ) {
        if self.pending
            && let Some(engine) = engine
        {
            self.capture_or_queue(view, state, store, engine);
        }
        if self.writing.as_ref().is_some_and(|task| task.is_finished()) {
            match self.writing.take().expect("Finished snapshot writer").await {
                Ok(Ok(receipt)) => {
                    view.show_snapshot_notice(
                        format!("Saved snapshot: {}", receipt.path.display()),
                        false,
                    );
                    if view.historical.enabled {
                        view.historical.reload(store);
                    }
                }
                Ok(Err(error)) => {
                    view.show_snapshot_notice(format!("Snapshot failed: {error:#}"), true)
                }
                Err(error) => {
                    view.show_snapshot_notice(format!("Snapshot write failed: {error}"), true)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
