use super::*;
use crate::{demo, tracker::ChainRuntime};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;
static NEXT: AtomicU64 = AtomicU64::new(0);
fn directory() -> PathBuf {
    std::env::temp_dir().join(format!(
        "portfolio-live-capture-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

#[tokio::test]
async fn background_save_keeps_captured_values_even_if_live_state_changes() {
    let path = directory();
    let store = SnapshotStore::new(path.clone());
    let mut current = demo::portfolio();
    let original_total = current.total();
    let captured_at = jiff::Timestamp::now();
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
    reads: Arc<AtomicU64>,
    permits: Arc<Semaphore>,
    fail: Arc<AtomicBool>,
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
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.permits.acquire().await.unwrap().forget();
        if self.fail.load(Ordering::SeqCst) {
            return vec![(
                format!("{}/snapshot", self.chain),
                Err(anyhow::anyhow!("RPC timed out")),
            )];
        }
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
fn capture_chain(chain: &str, permits: usize) -> CaptureChain {
    CaptureChain {
        chain: chain.into(),
        wallets: vec!["one".into(), "two".into()],
        reads: Default::default(),
        permits: Arc::new(Semaphore::new(permits)),
        fail: Default::default(),
    }
}

fn start(chains: &[&CaptureChain]) -> Engine {
    let runtimes = chains
        .iter()
        .map(|chain| ChainRuntime {
            collection: Default::default(),
            id: chain.chain.clone(),
            refresh_every: 100,
            poll_interval: Duration::from_secs(3600),
            adapter: Arc::new((*chain).clone()),
        })
        .collect();
    Engine::start(runtimes, None).unwrap()
}

async fn wait(engine: &mut Engine, ready: impl Fn(&Portfolio) -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if ready(&engine.state.borrow_and_update()) {
                break;
            }
            engine.state.changed().await.unwrap();
        }
    })
    .await
    .expect("Expected collection state");
}

async fn saved(
    capture: &mut SnapshotCapture,
    view: &mut View,
    store: &SnapshotStore,
    engine: &Engine,
) -> SavedSnapshot {
    // The writer fsyncs the file and directory. Keep the disk watchdog
    // independent of the mock adapters and collection timing.
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut ticks = tokio::time::interval(Duration::from_millis(10));
        while capture.writing.is_some() {
            ticks.tick().await;
            let state = engine.state.borrow().clone();
            capture.poll(view, &state, store, Some(engine)).await;
        }
    })
    .await
    .expect("Snapshot disk write timed out");
    let notice = &view.visible_snapshot_notice().unwrap().message;
    assert!(notice.starts_with("Saved snapshot:"), "{notice}");
    let files: Vec<_> = std::fs::read_dir(store.directory()).unwrap().collect();
    assert_eq!(files.len(), 1);
    serde_json::from_reader(std::fs::File::open(files[0].as_ref().unwrap().path()).unwrap())
        .unwrap()
}

#[tokio::test]
async fn loaded_snapshot_writes_immediately_while_a_refresh_is_blocked() {
    let path = directory();
    let store = SnapshotStore::new(path.clone());
    let alpha = capture_chain("alpha", 1);
    let mut engine = start(&[&alpha]);
    wait(&mut engine, |p| p.sources.len() == 2).await;
    engine.refresh_now();
    wait(&mut engine, |p| p.chains["alpha"].refreshing).await;
    let current = engine.state.borrow().clone();
    let requested_at = jiff::Timestamp::now();
    let mut view = View::default();
    let mut capture = SnapshotCapture::default();

    capture.request(&mut view, false, Some(&engine), &store);
    assert!(!capture.pending);
    assert!(capture.writing.is_some());
    let snapshot = saved(&mut capture, &mut view, &store, &engine).await;
    assert!(engine.state.borrow().chains["alpha"].refreshing);
    assert!(engine.state.borrow().collection.snapshot.is_none());
    assert_eq!(alpha.reads.load(Ordering::SeqCst), 2);
    assert_eq!(snapshot.point.net_worth_usd, current.total());
    assert!(snapshot.point.captured_at >= requested_at);
    for (key, source) in snapshot.sources {
        assert_eq!(source.fetched_at, current.sources[&key].fetched_at);
    }
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn queued_snapshot_reuses_the_first_in_flight_refresh_and_can_be_cancelled() {
    let path = directory();
    let store = SnapshotStore::new(path.clone());
    let alpha = capture_chain("alpha", 1);
    let beta = capture_chain("beta", 0);
    let mut engine = start(&[&alpha, &beta]);
    let mut view = View::default();
    let mut capture = SnapshotCapture::default();

    capture.request(&mut view, false, Some(&engine), &store);
    assert!(capture.pending);
    assert!(
        view.visible_snapshot_notice()
            .unwrap()
            .message
            .contains("0 of 2 chains ready")
    );
    capture.request(&mut view, false, Some(&engine), &store);
    assert!(!capture.pending);
    assert!(
        view.visible_snapshot_notice()
            .unwrap()
            .message
            .contains("cancelled")
    );
    assert!(!path.exists());

    wait(&mut engine, |p| {
        p.sources.len() == 2 && p.chains["beta"].refreshing
    })
    .await;
    capture.request(&mut view, false, Some(&engine), &store);
    assert!(capture.pending);
    assert!(
        view.visible_snapshot_notice()
            .unwrap()
            .message
            .contains("1 of 2 chains ready")
    );
    assert!(!path.exists());
    beta.permits.add_permits(1);
    wait(&mut engine, |p| p.sources.len() == 4).await;
    let current = engine.state.borrow().clone();
    capture
        .poll(&mut view, &current, &store, Some(&engine))
        .await;
    assert!(!capture.pending);
    let snapshot = saved(&mut capture, &mut view, &store, &engine).await;
    assert_eq!(snapshot.sources.len(), 4);
    assert_eq!(snapshot.point.net_worth_usd, current.total());
    assert_eq!(alpha.reads.load(Ordering::SeqCst), 1);
    assert_eq!(beta.reads.load(Ordering::SeqCst), 1);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn queued_snapshot_reports_a_missing_chain_failure_until_it_recovers() {
    let path = directory();
    let store = SnapshotStore::new(path.clone());
    let alpha = capture_chain("alpha", 1);
    alpha.fail.store(true, Ordering::SeqCst);
    let mut engine = start(&[&alpha]);
    let mut view = View::default();
    let mut capture = SnapshotCapture::default();
    capture.request(&mut view, false, Some(&engine), &store);
    wait(&mut engine, |p| p.errors.contains_key("alpha/snapshot")).await;
    let failed = engine.state.borrow().clone();
    capture
        .poll(&mut view, &failed, &store, Some(&engine))
        .await;
    assert!(capture.pending);
    assert!(!path.exists());
    let notice = view.visible_snapshot_notice().unwrap();
    assert!(notice.warning && notice.message.contains("alpha · RPC timed out"));

    alpha.fail.store(false, Ordering::SeqCst);
    alpha.permits.add_permits(1);
    engine.refresh_now();
    wait(&mut engine, |p| p.sources.len() == 2).await;
    let current = engine.state.borrow().clone();
    capture
        .poll(&mut view, &current, &store, Some(&engine))
        .await;
    let snapshot = saved(&mut capture, &mut view, &store, &engine).await;
    assert!(!snapshot.point.partial);
    assert_eq!(snapshot.sources.len(), 2);
    std::fs::remove_dir_all(path).unwrap();
}
