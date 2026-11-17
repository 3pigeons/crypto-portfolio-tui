//! Apply completed scopes and acknowledge full-portfolio snapshot requests.
//! Recording and UI publication consume only the resulting committed state.
use super::{control::Control, worker::Event};
use crate::model::Portfolio;
use jiff::Timestamp;
use std::{fs::File, io::Write};
use tokio::sync::{mpsc, watch};

pub(super) async fn publish(
    mut portfolio: Portfolio,
    state: watch::Sender<Portfolio>,
    mut events: mpsc::Receiver<Event>,
    control: watch::Sender<Control>,
    mut changes: watch::Receiver<Control>,
    mut recording: Option<File>,
) {
    loop {
        let event = tokio::select! {
            event = events.recv() => match event { Some(event) => Some(event), None => return },
            changed = changes.changed() => {
                if changed.is_err() { return; }
                None
            },
        };
        let intent = changes.borrow_and_update().clone();
        portfolio.collection.scope = intent.scope;
        portfolio.collection.snapshot = intent.snapshot;
        let mut refreshed = false;
        if let Some(event) = event {
            match event {
                Event::Head { chain, cursor } => {
                    let status = portfolio.chains.entry(chain.clone()).or_default();
                    status.cursor = Some(cursor);
                    status.last_head_at = Some(Timestamp::now());
                    portfolio.errors.remove(&format!("{chain}/RPC"));
                }
                Event::Error { chain, error } => {
                    portfolio.errors.insert(format!("{chain}/RPC"), error);
                }
                Event::Started { chain } => {
                    let status = portfolio.chains.entry(chain).or_default();
                    status.refreshing = true;
                    status.progress = None;
                }
                Event::Progress { chain, progress } => {
                    portfolio.chains.entry(chain).or_default().progress = Some(progress);
                }
                Event::Refreshed {
                    chain,
                    scope,
                    next,
                    sources,
                    baseline,
                    elapsed,
                } => {
                    let status = portfolio.chains.entry(chain.clone()).or_default();
                    status.next_refresh_cursor = Some(next);
                    status.refreshing = false;
                    status.progress = None;
                    if portfolio.apply_scoped_batch(&chain, scope.wallet.as_deref(), sources) {
                        baseline.record(elapsed);
                        portfolio.errors.remove(&format!("{chain}/initial"));
                        if let Some(id) = scope.snapshot {
                            control.send_if_modified(|intent| {
                                if let Some(request) = &mut intent.snapshot
                                    && request.id == id
                                {
                                    return request.completed.insert(chain.clone());
                                }
                                false
                            });
                            portfolio.collection.snapshot = control.borrow().snapshot.clone();
                        }
                        // A late publication outside the new selection updates
                        // its cache, without adding an unchanged focused bar.
                        let selected = portfolio.collection.effective_scope();
                        if portfolio.collection.chain_active(&chain)
                            && scope
                                .wallet
                                .as_deref()
                                .is_none_or(|wallet| selected.matches(&chain, wallet))
                        {
                            portfolio.sample();
                        }
                    }
                    refreshed = true;
                }
            }
        }
        if refreshed && let Some(file) = &mut recording {
            let mut recorded = portfolio.clone();
            recorded.history = portfolio.history.back().cloned().into_iter().collect();
            let written = serde_json::to_writer(&mut *file, &recorded.output())
                .and_then(|_| file.write_all(b"\n").map_err(serde_json::Error::io));
            if written.is_err() {
                portfolio.errors.insert(
                    "recording".into(),
                    "Unable to append portfolio recording".into(),
                );
            }
        }
        state.send_replace(portfolio.clone());
    }
}
