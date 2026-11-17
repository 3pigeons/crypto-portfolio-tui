//! Controlled multi-wallet adapter for scope scheduling and publication tests.
use async_trait::async_trait;
use crypto_portfolio_tui::{
    demo,
    model::{Portfolio, SourceSnapshot},
    tracker::{ChainAdapter, ChainRuntime, Engine, SourceResult},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;

pub struct ReadGate {
    pub wallet: Option<String>,
    pub ready: Arc<Notify>,
}
#[derive(Default)]
pub struct Calls {
    pub heads: AtomicUsize,
    pub reads: Mutex<Vec<Vec<String>>>,
    pub readers: AtomicUsize,
    pub slot: AtomicU64,
    pub value: AtomicI64,
    pub fail: AtomicBool,
    pub invalid_slot: AtomicBool,
    pub gates: Mutex<Vec<ReadGate>>,
}
impl Calls {
    pub fn count(&self) -> usize {
        self.reads.lock().unwrap().len()
    }
    pub fn last(&self) -> Vec<String> {
        self.reads
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }
    pub fn block(&self, wallet: Option<&str>) -> Arc<Notify> {
        let ready = Arc::new(Notify::new());
        self.gates.lock().unwrap().push(ReadGate {
            wallet: wallet.map(str::to_owned),
            ready: ready.clone(),
        });
        ready
    }
}
#[derive(Clone)]
pub struct ScopedChain {
    pub id: String,
    pub wallets: Vec<String>,
    pub calls: Arc<Calls>,
    wallet: Option<String>,
}
impl ScopedChain {
    pub fn new(id: &str, wallets: &[&str]) -> Self {
        Self {
            id: id.into(),
            wallets: wallets.iter().map(|wallet| (*wallet).into()).collect(),
            calls: Arc::new(Calls {
                slot: AtomicU64::new(100),
                value: AtomicI64::new(100),
                ..Default::default()
            }),
            wallet: None,
        }
    }
    pub fn runtime(&self) -> ChainRuntime {
        ChainRuntime {
            collection: Default::default(),
            id: self.id.clone(),
            refresh_every: 1,
            poll_interval: Duration::from_millis(100),
            adapter: Arc::new(self.clone()),
        }
    }
}
#[async_trait]
impl ChainAdapter for ScopedChain {
    fn wallet_addresses(&self) -> Vec<String> {
        self.wallets.clone()
    }
    fn for_wallet(&self, wallet: &str) -> Option<Arc<dyn ChainAdapter>> {
        if !self.wallets.iter().any(|configured| configured == wallet) {
            return None;
        }
        self.calls.readers.fetch_add(1, Ordering::SeqCst);
        let mut reader = self.clone();
        reader.wallet = Some(wallet.into());
        Some(Arc::new(reader))
    }
    async fn head(&self) -> anyhow::Result<u64> {
        self.calls.heads.fetch_add(1, Ordering::SeqCst);
        Ok(self.calls.slot.load(Ordering::SeqCst))
    }
    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult> {
        let wallets: Vec<_> = self
            .wallets
            .iter()
            .filter(|wallet| {
                self.wallet
                    .as_ref()
                    .is_none_or(|selected| selected == *wallet)
            })
            .cloned()
            .collect();
        self.calls.reads.lock().unwrap().push(wallets.clone());
        let ready = {
            let mut gates = self.calls.gates.lock().unwrap();
            gates
                .iter()
                .position(|gate| gate.wallet == self.wallet)
                .map(|index| gates.remove(index).ready)
        };
        if let Some(ready) = ready {
            ready.notified().await;
        }
        if self.calls.fail.load(Ordering::SeqCst) {
            return vec![(
                format!("{}/snapshot", self.id),
                Err(anyhow::anyhow!("fixture failure")),
            )];
        }
        wallets
            .into_iter()
            .flat_map(|wallet| {
                let mut snapshot = source(
                    &self.id,
                    &wallet,
                    cursor,
                    self.calls.value.load(Ordering::SeqCst),
                );
                let key = format!("{}/{wallet}/Wallet", self.id);
                if self.calls.invalid_slot.load(Ordering::SeqCst) {
                    snapshot.source = "Protocol".into();
                    snapshot.state_cursor = Some(cursor + 1);
                    vec![
                        (key.clone(), Ok(source(&self.id, &wallet, cursor, 100))),
                        (format!("{}/{wallet}/Protocol", self.id), Ok(snapshot)),
                    ]
                } else {
                    vec![(key, Ok(snapshot))]
                }
            })
            .collect()
    }
}
pub fn source(chain: &str, wallet: &str, cursor: u64, value: i64) -> SourceSnapshot {
    let mut source = demo::portfolio().sources["solana/DemoMainWallet/Wallet"].clone();
    source.chain = chain.into();
    source.wallet = wallet.into();
    source.label = wallet.into();
    source.cursor = cursor;
    source.state_cursor = Some(cursor);
    source.positions.truncate(1);
    source.positions[0].assets_usd = Some(value.into());
    source.positions[0].debt_usd = Some(0.into());
    source.positions[0].net_usd = Some(value.into());
    source
}
pub async fn wait(engine: &mut Engine, predicate: impl Fn(&Portfolio) -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if predicate(&engine.state.borrow()) {
                break;
            }
            engine.state.changed().await.unwrap();
        }
    })
    .await
    .expect("Expected collection publication");
}
