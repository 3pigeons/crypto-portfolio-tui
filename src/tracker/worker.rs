//! One chain's active scope. Paused workers wait for control changes without
//! polling; already-started requests finish and publish in their original scope.
use super::{
    ChainAdapter, ChainRuntime, RefreshSchedule, SourceResult,
    control::{Control, WorkerScope},
    wallets::WalletReaders,
};
use crate::scheduling::collection::{Baseline, Collection, Progress};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    time::{self, MissedTickBehavior},
};

pub(super) enum Event {
    Head {
        chain: String,
        cursor: u64,
    },
    Error {
        chain: String,
        error: String,
    },
    Started {
        chain: String,
    },
    Progress {
        chain: String,
        progress: Progress,
    },
    Refreshed {
        chain: String,
        scope: WorkerScope,
        next: u64,
        sources: Vec<SourceResult>,
        baseline: Baseline,
        elapsed: Duration,
    },
}

pub(super) async fn chain_worker(
    runtime: ChainRuntime,
    events: mpsc::Sender<Event>,
    control: watch::Receiver<Control>,
) {
    let (heads, latest) = watch::channel(None);
    tokio::join!(
        bootstrap_when_active(
            runtime.adapter.clone(),
            runtime.id.clone(),
            runtime.collection.clone(),
            control.clone()
        ),
        follow_when_active(&runtime, &heads, control.clone()),
        run_refresh_loop(&runtime, events, control, latest),
    );
}

async fn follow_when_active(
    runtime: &ChainRuntime,
    heads: &watch::Sender<Option<u64>>,
    mut control: watch::Receiver<Control>,
) {
    let wallets = runtime.adapter.wallet_addresses();
    let active = |intent: &Control| intent.target(&runtime.id, &wallets).is_some();
    let timeout = Duration::from_secs(runtime.collection.request_timeout_seconds);
    while control.wait_for(active).await.is_ok() {
        tokio::select! {
            biased;
            _ = control.wait_for(|intent| !active(intent)) => {
                heads.send_if_modified(|head| head.take().is_some());
            },
            _ = runtime.adapter.follow_heads(heads.clone(), timeout) => {
                heads.send_if_modified(|head| head.take().is_some());
                return;
            },
        }
    }
}

/// Session metadata may outlive the first read attempt. It must never gate
/// subsequent polling, recovery or navigation. Required metadata joins remain
/// inside the adapter's refresh graph.
async fn bootstrap_when_active(
    adapter: Arc<dyn ChainAdapter>,
    chain: String,
    limits: crate::config::CollectionConfig,
    mut control: watch::Receiver<Control>,
) {
    let wallets = adapter.wallet_addresses();
    loop {
        if control
            .borrow_and_update()
            .target(&chain, &wallets)
            .is_some()
        {
            let collection = Collection::new(limits, None);
            let _ = collection.run(adapter.bootstrap(), None).await;
            return;
        }
        if control.changed().await.is_err() {
            return;
        }
    }
}

async fn run_refresh_loop(
    runtime: &ChainRuntime,
    events: mpsc::Sender<Event>,
    mut control: watch::Receiver<Control>,
    mut heads: watch::Receiver<Option<u64>>,
) {
    let wallets = runtime.adapter.wallet_addresses();
    let mut readers = WalletReaders::new(runtime.adapter.clone());
    let mut baselines: BTreeMap<Option<String>, Baseline> = BTreeMap::new();
    let mut interval = time::interval(runtime.poll_interval);
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut schedule = RefreshSchedule::new(runtime.refresh_every);
    let mut previous: Option<WorkerScope> = None;
    let mut revision = 0;
    loop {
        let intent = control.borrow_and_update().clone();
        let Some(scope) = intent.target(&runtime.id, &wallets) else {
            previous = None;
            if control.changed().await.is_err() {
                return;
            }
            continue;
        };
        let force = previous.as_ref() != Some(&scope) || revision != intent.refresh;
        revision = intent.refresh;
        let streamed = if force {
            *heads.borrow_and_update()
        } else {
            let polling = heads.borrow().is_none();
            tokio::select! {
                _ = interval.tick(), if polling => *heads.borrow_and_update(),
                changed = heads.changed() => {
                    if changed.is_err() { return; }
                    let latest = *heads.borrow_and_update();
                    if latest.is_none() {
                        interval.reset_immediately();
                        continue;
                    }
                    latest
                },
                changed = control.changed() => {
                    if changed.is_err() { return; }
                    continue;
                },
            }
        };
        // Recheck immediately before starting network work, including a tick
        // that became ready at the same time as navigation.
        if control.borrow().target(&runtime.id, &wallets).as_ref() != Some(&scope) {
            continue;
        }
        previous = Some(scope.clone());
        let Some(reader) = readers.get(scope.wallet.as_deref()) else {
            continue;
        };
        let collect = async {
            let head = match streamed {
                Some(cursor) => Ok(cursor),
                None => {
                    let collection = Collection::new(runtime.collection.clone(), None);
                    collection
                        .run(reader.head(), None)
                        .await
                        .and_then(|result| result)
                }
            };
            let cursor = match head {
                Ok(cursor) => cursor,
                Err(error) => {
                    // A forced first attempt bypasses interval.tick(). Consume
                    // its polling window even when the head request fails.
                    interval.reset();
                    return events
                        .send(Event::Error {
                            chain: runtime.id.clone(),
                            error: format!("{error:#}"),
                        })
                        .await
                        .is_ok();
                }
            };
            if events
                .send(Event::Head {
                    chain: runtime.id.clone(),
                    cursor,
                })
                .await
                .is_err()
            {
                return false;
            }
            // A completed head poll need not start a now-unwanted refresh.
            if control.borrow().target(&runtime.id, &wallets).as_ref() != Some(&scope) {
                return true;
            }
            if force || schedule.due(cursor) {
                if events
                    .send(Event::Started {
                        chain: runtime.id.clone(),
                    })
                    .await
                    .is_err()
                {
                    return false;
                }
                let baseline = baselines.entry(scope.wallet.clone()).or_default().clone();
                let collection = baseline.begin(runtime.collection.clone());
                let (updates, mut progress) = watch::channel(collection.progress());
                let collect = collection.run(reader.read_sources(cursor), Some(updates));
                let mut collect = std::pin::pin!(collect);
                let result = loop {
                    tokio::select! {
                        result = &mut collect => break result,
                        changed = progress.changed() => {
                            if changed.is_ok() {
                                let update = progress.borrow_and_update().clone();
                                if events.send(Event::Progress { chain: runtime.id.clone(), progress: update }).await.is_err() { return false; }
                            }
                        }
                    }
                };
                let elapsed = collection.elapsed();
                let sources = result.unwrap_or_else(|error| {
                    baseline.reset();
                    vec![(format!("{}/collection", runtime.id), Err(error))]
                });
                let observed = sources
                    .iter()
                    .filter_map(|(_, result)| {
                        result.as_ref().ok().and_then(|s| {
                            s.state_cursor.or_else(|| {
                                (s.chain == "solana" && s.source == "Wallet").then_some(s.cursor)
                            })
                        })
                    })
                    .max()
                    .unwrap_or(cursor);
                schedule.attempted(observed);
                if events
                    .send(Event::Refreshed {
                        chain: runtime.id.clone(),
                        scope: scope.clone(),
                        next: schedule.next_cursor().unwrap(),
                        sources,
                        baseline,
                        elapsed,
                    })
                    .await
                    .is_err()
                {
                    return false;
                }
                interval.reset();
            }
            true
        };
        let alive = collect.await;
        if !alive {
            return;
        }
    }
}
