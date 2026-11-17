#[path = "support/scoped_chain.rs"]
mod scoped_chain;

use crypto_portfolio_tui::{config::CollectionConfig, tracker::Engine};
use scoped_chain::{ScopedChain, wait};
use std::{sync::atomic::Ordering, time::Duration};

#[tokio::test(start_paused = true)]
async fn stalled_refresh_exposes_progress_then_retains_the_exact_committed_sources() {
    let chain = ScopedChain::new("solana", &["one"]);
    let mut runtime = chain.runtime();
    runtime.poll_interval = Duration::from_secs(3600);
    runtime.collection = CollectionConfig {
        request_timeout_seconds: 1,
        ..Default::default()
    };
    let mut engine = Engine::start(vec![runtime], None).unwrap();
    wait(&mut engine, |p| !p.sources.is_empty()).await;
    assert_eq!(chain.calls.count(), 1);
    let sources = serde_json::to_value(&engine.state.borrow().sources).unwrap();
    let before_history = engine.state.borrow().history.len();
    let ready = chain.calls.block(None);
    chain.calls.value.store(200, Ordering::SeqCst);
    engine.refresh_now();
    wait(&mut engine, |p| p.chains["solana"].progress.is_some()).await;
    assert!(engine.state.borrow().chains["solana"].refreshing);
    wait(&mut engine, |p| p.errors.contains_key("solana/collection")).await;
    let p = engine.state.borrow();
    assert_eq!(chain.calls.count(), 2);
    assert_eq!(chain.calls.last(), vec!["one"]);
    assert!(p.errors["solana/collection"].contains("learned deadline"));
    assert_eq!(serde_json::to_value(&p.sources).unwrap(), sources);
    assert_eq!(p.history.len(), before_history);
    assert!(!p.chains["solana"].refreshing);
    assert!(p.chains["solana"].progress.is_none());
    drop(p);
    // The blocked read has been dropped: releasing its gate cannot publish it.
    ready.notify_one();
    tokio::task::yield_now().await;
    assert_eq!(
        serde_json::to_value(&engine.state.borrow().sources).unwrap(),
        sources
    );
}

#[tokio::test(start_paused = true)]
async fn first_collection_is_unbounded_and_a_deadline_failure_relearns() {
    let chain = ScopedChain::new("solana", &["one"]);
    let gate = chain.calls.block(None);
    let mut runtime = chain.runtime();
    runtime.poll_interval = Duration::from_secs(3600);
    runtime.collection.request_timeout_seconds = 1;
    let mut engine = Engine::start(vec![runtime], None).unwrap();
    wait(&mut engine, |p| p.chains["solana"].progress.is_some()).await;
    tokio::time::advance(Duration::from_secs(1000)).await;
    tokio::task::yield_now().await;
    assert_eq!(
        engine.state.borrow().chains["solana"]
            .progress
            .as_ref()
            .unwrap()
            .budget_seconds,
        None
    );
    assert!(engine.state.borrow().sources.is_empty());
    gate.notify_one();
    wait(&mut engine, |p| !p.sources.is_empty()).await;
    let blocked = chain.calls.block(None);
    engine.refresh_now();
    wait(&mut engine, |p| {
        p.chains["solana"]
            .progress
            .as_ref()
            .is_some_and(|progress| progress.budget_seconds.is_some())
    })
    .await;
    tokio::time::advance(Duration::from_secs(3000)).await;
    wait(&mut engine, |p| p.errors.contains_key("solana/collection")).await;
    let next = chain.calls.block(None);
    engine.refresh_now();
    wait(&mut engine, |p| p.chains["solana"].progress.is_some()).await;
    assert_eq!(
        engine.state.borrow().chains["solana"]
            .progress
            .as_ref()
            .unwrap()
            .budget_seconds,
        None
    );
    blocked.notify_one();
    next.notify_one();
    wait(&mut engine, |p| !p.chains["solana"].refreshing).await;
}

#[tokio::test(start_paused = true)]
async fn rejected_state_never_teaches_a_baseline() {
    let chain = ScopedChain::new("solana", &["one"]);
    chain.calls.fail.store(true, Ordering::SeqCst);
    let mut runtime = chain.runtime();
    runtime.poll_interval = Duration::from_secs(3600);
    runtime.collection.request_timeout_seconds = 1;
    let mut engine = Engine::start(vec![runtime], None).unwrap();
    wait(&mut engine, |p| p.errors.contains_key("solana/snapshot")).await;
    let gate = chain.calls.block(None);
    chain.calls.fail.store(false, Ordering::SeqCst);
    engine.refresh_now();
    wait(&mut engine, |p| p.chains["solana"].progress.is_some()).await;
    assert_eq!(
        engine.state.borrow().chains["solana"]
            .progress
            .as_ref()
            .unwrap()
            .budget_seconds,
        None
    );
    tokio::time::advance(Duration::from_secs(10)).await;
    gate.notify_one();
    wait(&mut engine, |p| !p.sources.is_empty()).await;
    let gate = chain.calls.block(None);
    engine.refresh_now();
    wait(&mut engine, |p| p.chains["solana"].progress.is_some()).await;
    assert!(
        engine.state.borrow().chains["solana"]
            .progress
            .as_ref()
            .unwrap()
            .budget_seconds
            .unwrap()
            >= 20
    );
    gate.notify_one();
    wait(&mut engine, |p| !p.chains["solana"].refreshing).await;
}
