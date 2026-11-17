//! Queued captures wait for usable publications, and then freeze the same
//! values/time as the live bar. No quote service or extra refresh is invoked.
use async_trait::async_trait;
use crypto_portfolio_tui::{
    demo,
    model::{ChainStatus, Portfolio, SourceSnapshot},
    snapshots::PendingSnapshot,
    tracker::{ChainAdapter, ChainRuntime, Engine, SourceResult},
};
use jiff::{SignedDuration, Timestamp};
use rust_decimal::Decimal;
use std::{sync::Arc, time::Duration};
use tokio::sync::Notify;

fn source(chain: &str, value: i64) -> SourceSnapshot {
    let mut source = demo::portfolio().sources["solana/DemoMainWallet/Wallet"].clone();
    source.chain = chain.into();
    source.positions.truncate(1);
    source.positions[0].assets_usd = Some(value.into());
    source.positions[0].debt_usd = Some(Decimal::ZERO);
    source.positions[0].net_usd = Some(value.into());
    source
}
fn initial() -> Portfolio {
    let mut p = Portfolio::default();
    for chain in ["fast", "slow"] {
        p.chains.insert(chain.into(), ChainStatus::default());
        p.errors.insert(
            format!("{chain}/initial"),
            "Waiting for first refresh".into(),
        );
    }
    p
}
fn commit(p: &mut Portfolio, chain: &str, value: i64) {
    assert!(p.apply_batch(
        chain,
        vec![(format!("{chain}/wallet/Wallet"), Ok(source(chain, value)))]
    ));
    p.chains.get_mut(chain).unwrap().refreshing = false;
    p.sample();
}
fn loaded() -> Portfolio {
    let mut p = initial();
    commit(&mut p, "fast", 100);
    commit(&mut p, "slow", 200);
    p
}

#[test]
fn startup_request_waits_for_every_chain_and_saves_the_latest_bar_not_the_first_source() {
    let mut p = initial();
    let request = PendingSnapshot::request(&p);
    assert_eq!(request.waiting_for(&p), vec!["fast", "slow"]);
    assert!(request.capture_if_ready(&p).unwrap().is_none());
    commit(&mut p, "fast", 100);
    assert!(p.history.is_empty());
    assert_eq!(request.waiting_for(&p), vec!["slow"]);
    assert!(request.capture_if_ready(&p).unwrap().is_none());
    commit(&mut p, "slow", 200);
    let saved = request.capture_if_ready(&p).unwrap().unwrap();
    assert_eq!(saved.sources.len(), 2);
    assert_eq!(saved.point.net_worth_usd, Decimal::from(300));
    assert_eq!(saved.point.captured_at, p.history.back().unwrap().at);
    assert!(!saved.point.partial);
}

#[test]
fn ongoing_refreshes_finish_once_without_waiting_for_fast_chains_to_become_idle() {
    let mut p = loaded();
    p.chains.get_mut("fast").unwrap().refreshing = true;
    p.chains.get_mut("slow").unwrap().refreshing = true;
    let request = PendingSnapshot::request(&p);
    assert!(request.capture_if_ready(&p).unwrap().is_none());
    commit(&mut p, "fast", 110);
    p.chains.get_mut("fast").unwrap().refreshing = true;
    assert_eq!(request.waiting_for(&p), vec!["slow"]);
    commit(&mut p, "slow", 220);
    assert!(p.chains["fast"].refreshing);
    let saved = request.capture_if_ready(&p).unwrap().unwrap();
    assert_eq!(saved.point.net_worth_usd, Decimal::from(330));
    assert_eq!(saved.point.captured_at, p.history.back().unwrap().at);
}

#[test]
fn failed_refresh_keeps_request_pending_until_success_even_at_the_same_block() {
    let mut p = loaded();
    p.chains.get_mut("slow").unwrap().refreshing = true;
    let original = p.sources["slow/wallet/Wallet"].clone();
    let request = PendingSnapshot::request(&p);
    let generation = p.refresh_generations["slow"];
    assert!(!p.apply_batch(
        "slow",
        vec![("slow/snapshot".into(), Err(anyhow::anyhow!("RPC failed")))]
    ));
    p.chains.get_mut("slow").unwrap().refreshing = false;
    assert_eq!(p.refresh_generations["slow"], generation);
    assert!(request.capture_if_ready(&p).unwrap().is_none());
    assert!(p.apply_batch("slow", vec![("slow/wallet/Wallet".into(), Ok(original))]));
    p.sample();
    assert_eq!(p.refresh_generations["slow"], generation + 1);
    assert!(request.capture_if_ready(&p).unwrap().is_some());
}

#[test]
fn existing_unpriced_tokens_and_notices_do_not_leave_a_loaded_request_waiting_forever() {
    let mut p = loaded();
    let s = p.sources.get_mut("slow/wallet/Wallet").unwrap();
    let mut unpriced = s.positions[0].clone();
    unpriced.id = "test-token".into();
    unpriced.net_usd = None;
    unpriced.assets_usd = None;
    s.positions.push(unpriced);
    s.notices.push("Rewards excluded".into());
    p.sample();
    let saved = PendingSnapshot::request(&p)
        .capture_if_ready(&p)
        .unwrap()
        .unwrap();
    assert_eq!(
        saved.point.net_worth_usd,
        p.history.back().unwrap().total_usd
    );
    assert!(saved.point.partial);
    assert_eq!(saved.point.unpriced_positions, 1);
}

#[test]
fn an_idle_request_uses_the_bar_timestamp_and_refuses_values_without_a_matching_bar() {
    let mut p = loaded();
    let bar_time = Timestamp::now() - SignedDuration::from_secs(30);
    Arc::make_mut(p.history.back_mut().unwrap()).at = bar_time;
    let request = PendingSnapshot::request(&p);
    let saved = request.capture_if_ready(&p).unwrap().unwrap();
    assert_eq!(saved.point.captured_at, bar_time);
    p.sources.get_mut("fast/wallet/Wallet").unwrap().positions[0].net_usd =
        Some(Decimal::from(999));
    assert!(request.capture_if_ready(&p).is_err());
    p.history.clear();
    assert!(request.capture_if_ready(&p).unwrap().is_none());
}

struct GatedChain {
    chain: &'static str,
    value: i64,
    ready: Arc<Notify>,
}
#[async_trait]
impl ChainAdapter for GatedChain {
    async fn head(&self) -> anyhow::Result<u64> {
        Ok(300_000_020)
    }
    async fn read_sources(&self, _: u64) -> Vec<SourceResult> {
        self.ready.notified().await;
        vec![(
            format!("{}/wallet/Wallet", self.chain),
            Ok(source(self.chain, self.value)),
        )]
    }
}
#[tokio::test]
async fn a_request_survives_real_engine_startup_and_completes_after_the_slow_chain() {
    let fast = Arc::new(Notify::new());
    let slow = Arc::new(Notify::new());
    let runtimes = [("fast", 100, fast.clone()), ("slow", 200, slow.clone())]
        .into_iter()
        .map(|(chain, value, ready)| ChainRuntime {
            collection: Default::default(),
            id: chain.into(),
            refresh_every: 100,
            poll_interval: Duration::from_secs(3600),
            adapter: Arc::new(GatedChain {
                chain,
                value,
                ready,
            }),
        })
        .collect();
    let mut engine = Engine::start(runtimes, None).unwrap();
    let request = PendingSnapshot::request(&engine.state.borrow());
    fast.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            engine.state.changed().await.unwrap();
            if engine
                .state
                .borrow()
                .sources
                .values()
                .any(|s| s.chain == "fast")
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        request
            .capture_if_ready(&engine.state.borrow())
            .unwrap()
            .is_none()
    );
    slow.notify_one();
    let saved = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            engine.state.changed().await.unwrap();
            if let Some(saved) = request.capture_if_ready(&engine.state.borrow()).unwrap() {
                break saved;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(saved.point.net_worth_usd, Decimal::from(300));
    assert_eq!(saved.sources.len(), 2);
    assert_eq!(
        saved.point.captured_at,
        engine.state.borrow().history.back().unwrap().at
    );
}
