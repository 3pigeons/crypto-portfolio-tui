//! Queue, cancel and persist a capture without blocking the UI event loop.
use crate::{
    model::Portfolio,
    snapshots::{PendingSnapshot, SavedSnapshot, SnapshotStore},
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
    pending: Option<PendingSnapshot>,
    writing: Option<JoinHandle<Result<SnapshotReceipt>>>,
}
impl SnapshotCapture {
    pub fn request(&mut self, view: &mut View, demo: bool, engine: Option<&Engine>) {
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
        } else if self.pending.is_some() {
            if let Some(id) = self.pending.as_ref().and_then(PendingSnapshot::refresh_id)
                && let Some(engine) = engine
            {
                engine.finish_snapshot(id);
            }
            self.pending = None;
            view.show_snapshot_notice("Snapshot request cancelled.".into(), false);
        } else if let Some(engine) = engine {
            let current = engine.state.borrow().clone();
            let request = PendingSnapshot::after_full_refresh(&current, engine.begin_snapshot());
            view.show_snapshot_notice(request.message(&current), false);
            self.pending = Some(request);
        }
    }
    pub async fn poll(
        &mut self,
        view: &mut View,
        state: &Portfolio,
        store: &SnapshotStore,
        engine: Option<&Engine>,
    ) {
        if self.writing.is_none()
            && let Some(pending) = &self.pending
        {
            match pending.capture_if_ready(state) {
                Ok(Some(snapshot)) => {
                    let destination = store.clone();
                    self.writing = Some(tokio::task::spawn_blocking(move || {
                        write_live_snapshot(destination, snapshot)
                    }));
                    if let Some(id) = pending.refresh_id()
                        && let Some(engine) = engine
                    {
                        engine.finish_snapshot(id);
                    }
                    self.pending = None;
                    view.show_snapshot_notice("Saving the latest portfolio bar…".into(), false);
                }
                Ok(None) => view.show_snapshot_notice(pending.message(state), false),
                Err(error) => view
                    .show_snapshot_notice(format!("Snapshot queued · {error:#} · s: cancel"), true),
            }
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
