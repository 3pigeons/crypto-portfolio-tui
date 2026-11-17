//! Slow optional bootstrap work must not hold the refresh loop or its retries.
use async_trait::async_trait;
use crypto_portfolio_tui::{
    demo,
    tracker::{ChainAdapter, ChainRuntime, Engine, SourceResult},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;

struct SlowBootstrap {
    started: AtomicBool,
    finished: AtomicBool,
    release: Notify,
    heads: AtomicUsize,
    head_started: Mutex<Vec<tokio::time::Instant>>,
    fail_first_head: bool,
}
#[async_trait]
impl ChainAdapter for SlowBootstrap {
    async fn bootstrap(&self) {
        self.started.store(true, Ordering::SeqCst);
        self.release.notified().await;
        self.finished.store(true, Ordering::SeqCst);
    }
    async fn head(&self) -> anyhow::Result<u64> {
        self.head_started
            .lock()
            .unwrap()
            .push(tokio::time::Instant::now());
        let attempt = self.heads.fetch_add(1, Ordering::SeqCst);
        anyhow::ensure!(
            !self.fail_first_head || attempt != 0,
            "First head unavailable"
        );
        Ok(300_000_020)
    }
    async fn read_sources(&self, _: u64) -> Vec<SourceResult> {
        let source = demo::portfolio().sources["solana/DemoMainWallet/Wallet"].clone();
        vec![("solana/DemoMainWallet/Wallet".into(), Ok(source))]
    }
}
fn engine(fail_first_head: bool) -> (Engine, Arc<SlowBootstrap>) {
    let adapter = Arc::new(SlowBootstrap {
        started: AtomicBool::new(false),
        finished: AtomicBool::new(false),
        release: Notify::new(),
        heads: AtomicUsize::new(0),
        head_started: Mutex::new(Vec::new()),
        fail_first_head,
    });
    let engine = Engine::start(
        vec![ChainRuntime {
            collection: Default::default(),
            id: "solana".into(),
            refresh_every: 100,
            poll_interval: Duration::from_millis(100),
            adapter: adapter.clone(),
        }],
        None,
    )
    .unwrap();
    (engine, adapter)
}
async fn wait(engine: &mut Engine, generation: u64) {
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if engine
                .state
                .borrow()
                .refresh_generations
                .get("solana")
                .copied()
                .unwrap_or(0)
                >= generation
            {
                return;
            }
            engine.state.changed().await.unwrap();
        }
    })
    .await
    .expect("Refresh must progress while bootstrap remains pending");
}
#[tokio::test(start_paused = true)]
async fn a_failed_initial_head_retries_without_waiting_for_bootstrap() {
    let (mut engine, adapter) = engine(true);
    wait(&mut engine, 1).await;
    assert!(adapter.started.load(Ordering::SeqCst));
    assert!(!adapter.finished.load(Ordering::SeqCst));
    assert_eq!(adapter.heads.load(Ordering::SeqCst), 2);
    let attempts = adapter.head_started.lock().unwrap();
    assert!(attempts[1].duration_since(attempts[0]) >= Duration::from_millis(100));
    assert!(!engine.state.borrow().errors.contains_key("solana/RPC"));
}
#[tokio::test(start_paused = true)]
async fn refresh_control_does_not_wait_for_optional_bootstrap_after_first_publication() {
    let (mut engine, adapter) = engine(false);
    wait(&mut engine, 1).await;
    engine.refresh_now();
    wait(&mut engine, 2).await;
    assert!(adapter.started.load(Ordering::SeqCst));
    assert!(!adapter.finished.load(Ordering::SeqCst));
}

#[tokio::test(start_paused = true)]
async fn bootstrap_waits_for_initial_activation_and_finishing_it_does_not_resume_a_paused_chain() {
    use crypto_portfolio_tui::model::collection::CollectionScope;
    let (mut engine, adapter) = engine(false);
    let excluded = CollectionScope {
        chain: Some("ethereum".into()),
        wallet: None,
    };
    engine.select_scope(excluded.clone());
    tokio::time::timeout(Duration::from_secs(1), async {
        while engine.state.borrow().collection.scope != excluded {
            engine.state.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(!adapter.started.load(Ordering::SeqCst));
    assert_eq!(adapter.heads.load(Ordering::SeqCst), 0);
    engine.select_scope(CollectionScope::default());
    wait(&mut engine, 1).await;
    assert!(adapter.started.load(Ordering::SeqCst));
    engine.select_scope(excluded.clone());
    tokio::time::timeout(Duration::from_secs(1), async {
        while engine.state.borrow().collection.scope != excluded {
            engine.state.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let heads = adapter.heads.load(Ordering::SeqCst);
    adapter.release.notify_one();
    tokio::time::advance(Duration::from_secs(1)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(adapter.finished.load(Ordering::SeqCst));
    assert_eq!(adapter.heads.load(Ordering::SeqCst), heads);
}
