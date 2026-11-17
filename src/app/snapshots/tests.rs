use super::*;
use crate::demo;
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn directory() -> PathBuf {
    std::env::temp_dir().join(format!(
        "portfolio-live-capture-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

#[tokio::test]
async fn background_save_keeps_bar_values_even_if_live_state_changes() {
    let path = directory();
    let store = SnapshotStore::new(path.clone());
    let mut current = demo::portfolio();
    let original_total = current.total();
    let captured_at = current.history.back().unwrap().at;
    let captured = SavedSnapshot::capture(&current, None, captured_at).unwrap();
    let task = tokio::task::spawn_blocking(move || write_live_snapshot(store, captured));
    current.sources.clear();
    let receipt = task.await.unwrap().unwrap();
    let saved: SavedSnapshot =
        serde_json::from_reader(std::fs::File::open(&receipt.path).unwrap()).unwrap();
    assert_eq!(saved.point.net_worth_usd, original_total);
    assert_eq!(saved.point.captured_at, captured_at);
    assert_eq!(saved.sources.len(), 2);
    assert!(!saved.point.partial);
    assert_eq!(saved.point.chains["solana"].state_cursor, Some(300_000_020));
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn background_save_reports_partial_coverage_and_disk_errors() {
    let path = directory();
    let mut current = demo::portfolio();
    current.errors.insert(
        "solana/snapshot".into(),
        "Refresh failed; prior data retained".into(),
    );
    let captured = SavedSnapshot::capture(&current, None, jiff::Timestamp::now()).unwrap();
    let store = SnapshotStore::new(path.clone());
    let receipt = tokio::task::spawn_blocking(move || write_live_snapshot(store, captured))
        .await
        .unwrap()
        .unwrap();
    let saved: SavedSnapshot =
        serde_json::from_reader(std::fs::File::open(&receipt.path).unwrap()).unwrap();
    assert!(saved.point.partial);
    let blocker = path.join("ordinary-file");
    std::fs::write(&blocker, b"unchanged").unwrap();
    let captured = SavedSnapshot::capture(&current, None, jiff::Timestamp::now()).unwrap();
    assert!(write_live_snapshot(SnapshotStore::new(blocker.clone()), captured).is_err());
    assert_eq!(std::fs::read(blocker).unwrap(), b"unchanged");
    std::fs::remove_dir_all(path).unwrap();
}

#[derive(Clone)]
struct CaptureChain {
    chain: String,
    wallets: Vec<String>,
}
#[async_trait::async_trait]
impl crate::tracker::ChainAdapter for CaptureChain {
    fn wallet_addresses(&self) -> Vec<String> {
        self.wallets.clone()
    }
    fn for_wallet(&self, wallet: &str) -> Option<std::sync::Arc<dyn crate::tracker::ChainAdapter>> {
        let mut reader = self.clone();
        reader.wallets.retain(|configured| configured == wallet);
        (!reader.wallets.is_empty()).then(|| std::sync::Arc::new(reader) as _)
    }
    async fn head(&self) -> Result<u64> {
        Ok(300_000_020)
    }
    async fn read_sources(&self, _: u64) -> Vec<crate::tracker::SourceResult> {
        self.wallets
            .iter()
            .map(|wallet| {
                let mut source = demo::portfolio().sources["solana/DemoMainWallet/Wallet"].clone();
                source.chain = self.chain.clone();
                source.wallet = wallet.clone();
                (format!("{}/{wallet}/Wallet", self.chain), Ok(source))
            })
            .collect()
    }
}
#[tokio::test]
async fn in_app_capture_refreshes_all_wallets_saves_and_restores_selection_or_cancels() {
    use crate::{model::collection::CollectionScope, tracker::ChainRuntime};
    use std::{sync::Arc, time::Duration};
    let path = directory();
    let store = SnapshotStore::new(path.clone());
    let runtimes = ["alpha", "beta"]
        .into_iter()
        .map(|chain| ChainRuntime {
            collection: Default::default(),
            id: chain.into(),
            refresh_every: 100,
            poll_interval: Duration::from_secs(3600),
            adapter: Arc::new(CaptureChain {
                chain: chain.into(),
                wallets: vec!["one".into(), "two".into()],
            }),
        })
        .collect();
    let mut engine = Engine::start(runtimes, None).unwrap();
    let selected = CollectionScope {
        chain: Some("alpha".into()),
        wallet: Some("one".into()),
    };
    engine.select_scope(selected.clone());
    let mut view = View::default();
    let mut capture = SnapshotCapture::default();
    capture.request(&mut view, false, Some(&engine));
    // Refresh progress is event-driven. Do not spin on an unchanged portfolio
    // while waiting for the workers to publish their full-wallet batches.
    let refreshed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = engine.state.borrow_and_update().clone();
            capture.poll(&mut view, &state, &store, Some(&engine)).await;
            if capture.pending.is_none() {
                break;
            }
            engine.state.changed().await.unwrap();
        }
    })
    .await;
    assert!(
        refreshed.is_ok(),
        "Snapshot refresh timed out: collection={:?}, errors={:?}, notice={:?}",
        engine.state.borrow().collection,
        engine.state.borrow().errors,
        view.visible_snapshot_notice().map(|notice| &notice.message),
    );
    // The writer syncs both the file and directory to disk. Give that blocking
    // work its own watchdog and poll on UI-like ticks rather than busy-yielding.
    let written = tokio::time::timeout(Duration::from_secs(30), async {
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while capture.writing.is_some() {
            tick.tick().await;
            let state = engine.state.borrow_and_update().clone();
            capture.poll(&mut view, &state, &store, Some(&engine)).await;
        }
    })
    .await;
    assert!(
        written.is_ok(),
        "Snapshot disk write timed out: notice={:?}",
        view.visible_snapshot_notice().map(|notice| &notice.message),
    );
    assert!(
        view.visible_snapshot_notice()
            .unwrap()
            .message
            .starts_with("Saved snapshot:"),
        "Snapshot save failed: {:?}",
        view.visible_snapshot_notice().map(|notice| &notice.message),
    );
    let files: Vec<_> = std::fs::read_dir(&path).unwrap().collect();
    assert_eq!(files.len(), 1);
    let saved: SavedSnapshot =
        serde_json::from_reader(std::fs::File::open(files[0].as_ref().unwrap().path()).unwrap())
            .unwrap();
    assert_eq!(saved.sources.len(), 4);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = engine.state.borrow_and_update().clone();
            if state.collection.snapshot.is_none() && state.collection.scope == selected {
                break;
            }
            engine.state.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    capture.request(&mut view, false, Some(&engine));
    capture.request(&mut view, false, Some(&engine));
    assert!(capture.pending.is_none());
    assert!(
        view.visible_snapshot_notice()
            .unwrap()
            .message
            .contains("cancelled")
    );
    std::fs::remove_dir_all(path).unwrap();
}
