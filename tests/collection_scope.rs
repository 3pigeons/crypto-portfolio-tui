#[path = "support/scoped_chain.rs"]
mod fixture;
use crypto_portfolio_tui::{
    model::{Portfolio, collection::CollectionScope},
    tracker::Engine,
};
use fixture::{ScopedChain, source, wait};
use std::{sync::atomic::Ordering, time::Duration};

fn scope(chain: Option<&str>, wallet: Option<&str>) -> CollectionScope {
    CollectionScope {
        chain: chain.map(str::to_owned),
        wallet: wallet.map(str::to_owned),
    }
}
fn key(chain: &str, wallet: &str) -> String {
    format!("{chain}/{wallet}/Wallet")
}
async fn started() -> (Engine, ScopedChain, ScopedChain) {
    let alpha = ScopedChain::new("alpha", &["alice", "bob"]);
    let beta = ScopedChain::new("beta", &["alice", "charlie"]);
    let mut engine = Engine::start(vec![alpha.runtime(), beta.runtime()], None).unwrap();
    wait(&mut engine, |p| {
        p.sources.len() == 4 && p.chains.values().all(|status| !status.refreshing)
    })
    .await;
    (engine, alpha, beta)
}
async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn navigation_pauses_unselected_requests_retains_balances_and_reuses_wallet_readers() {
    let (mut engine, alpha, beta) = started().await;
    let original_bob = engine.state.borrow().sources[&key("alpha", "bob")].clone();
    let original_beta = engine.state.borrow().sources[&key("beta", "alice")].clone();
    alpha.calls.value.store(200, Ordering::SeqCst);
    alpha.calls.slot.store(101, Ordering::SeqCst);
    engine.select_scope(scope(Some("alpha"), Some("alice")));
    wait(&mut engine, |p| {
        p.sources[&key("alpha", "alice")].cursor == 101
    })
    .await;
    settle().await;
    assert_eq!(alpha.calls.last(), ["alice"]);
    let beta_heads = beta.calls.heads.load(Ordering::SeqCst);
    let beta_reads = beta.calls.count();
    tokio::time::advance(Duration::from_millis(500)).await;
    settle().await;
    assert_eq!(beta.calls.heads.load(Ordering::SeqCst), beta_heads);
    assert_eq!(beta.calls.count(), beta_reads);
    let current = engine.state.borrow().clone();
    assert_eq!(
        current.sources[&key("alpha", "bob")].cursor,
        original_bob.cursor
    );
    assert_eq!(
        current.sources[&key("alpha", "bob")].fetched_at,
        original_bob.fetched_at
    );
    assert_eq!(
        current.sources[&key("beta", "alice")].fetched_at,
        original_beta.fetched_at
    );
    assert_eq!(current.chains["alpha"].snapshot_cursor, None);
    assert!(current.collection.has_paused());
    assert_eq!(current.total(), 500.into());

    let reads = alpha.calls.count();
    engine.refresh_now();
    wait(&mut engine, |_| alpha.calls.count() > reads).await;
    settle().await;
    assert_eq!(alpha.calls.last(), ["alice"]);
    assert_eq!(beta.calls.count(), beta_reads);

    engine.select_scope(scope(None, Some("alice")));
    wait(&mut engine, |p| {
        p.collection.scope.chain.is_none()
            && beta.calls.last() == ["alice"]
            && !p.chains["beta"].refreshing
    })
    .await;
    engine.select_scope(scope(Some("alpha"), None));
    wait(&mut engine, |p| {
        p.sources[&key("alpha", "bob")].cursor == 101
    })
    .await;
    assert_eq!(alpha.calls.last(), ["alice", "bob"]);
    engine.select_scope(scope(Some("alpha"), Some("alice")));
    wait(&mut engine, |p| {
        p.collection.scope.wallet.as_deref() == Some("alice")
            && alpha.calls.last() == ["alice"]
            && !p.chains["alpha"].refreshing
    })
    .await;
    assert_eq!(alpha.calls.readers.load(Ordering::SeqCst), 1);

    engine.select_scope(CollectionScope::default());
    wait(&mut engine, |p| {
        !p.collection.has_paused()
            && alpha.calls.last() == ["alice", "bob"]
            && beta.calls.last() == ["alice", "charlie"]
            && p.chains.values().all(|status| !status.refreshing)
    })
    .await;
    assert_eq!(engine.state.borrow().sources.len(), 4);
    assert_eq!(
        engine.state.borrow().chains["alpha"].snapshot_cursor,
        Some(101)
    );
}

#[tokio::test(start_paused = true)]
async fn a_started_refresh_finishes_in_its_original_scope_after_navigation() {
    let (mut engine, alpha, beta) = started().await;
    let gate = alpha.calls.block(Some("alice"));
    alpha.calls.value.store(250, Ordering::SeqCst);
    engine.select_scope(scope(Some("alpha"), Some("alice")));
    wait(&mut engine, |_| alpha.calls.last() == ["alice"]).await;
    engine.select_scope(scope(Some("beta"), None));
    wait(&mut engine, |p| {
        p.collection.scope.chain.as_deref() == Some("beta") && beta.calls.count() >= 2
    })
    .await;
    settle().await;
    let bars = engine.state.borrow().history.len();
    gate.notify_one();
    wait(&mut engine, |p| {
        p.sources[&key("alpha", "alice")].positions[0].net_usd == Some(250.into())
            && !p.chains["alpha"].refreshing
    })
    .await;
    assert_eq!(engine.state.borrow().history.len(), bars);
    let reads = alpha.calls.count();
    let heads = alpha.calls.heads.load(Ordering::SeqCst);
    tokio::time::advance(Duration::from_millis(500)).await;
    settle().await;
    assert_eq!(alpha.calls.count(), reads);
    assert_eq!(alpha.calls.heads.load(Ordering::SeqCst), heads);
    assert_eq!(
        engine.state.borrow().sources[&key("alpha", "bob")].positions[0].net_usd,
        Some(100.into())
    );
}

#[tokio::test(start_paused = true)]
async fn snapshot_collection_activates_only_chains_missing_wallet_balances() {
    let alpha = ScopedChain::new("alpha", &["alice", "bob"]);
    let beta = ScopedChain::new("beta", &["alice", "charlie"]);
    let mut engine = Engine::start(vec![alpha.runtime(), beta.runtime()], None).unwrap();
    engine.select_scope(scope(Some("alpha"), None));
    wait(&mut engine, |p| p.sources.len() == 2).await;
    let alpha_reads = alpha.calls.count();
    let waiting = engine.state.borrow().chains_without_balances();
    assert_eq!(waiting, ["beta".to_owned()].into());
    engine.set_snapshot_chains(waiting);
    wait(&mut engine, |p| p.chains_without_balances().is_empty()).await;
    assert_eq!(beta.calls.last(), ["alice", "charlie"]);
    assert_eq!(alpha.calls.count(), alpha_reads);

    let beta_heads = beta.calls.heads.load(Ordering::SeqCst);
    engine.set_snapshot_chains(Default::default());
    wait(&mut engine, |p| {
        p.collection.snapshot.is_none() && p.collection.has_paused()
    })
    .await;
    tokio::time::advance(Duration::from_millis(500)).await;
    settle().await;
    assert_eq!(beta.calls.count(), 1);
    assert_eq!(beta.calls.heads.load(Ordering::SeqCst), beta_heads);
}

#[tokio::test(start_paused = true)]
async fn cancelling_snapshot_collection_restores_the_latest_selection_and_finishes_started_reads() {
    let alpha = ScopedChain::new("alpha", &["alice", "bob"]);
    let beta = ScopedChain::new("beta", &["alice", "charlie"]);
    let mut engine = Engine::start(vec![alpha.runtime(), beta.runtime()], None).unwrap();
    engine.select_scope(scope(Some("alpha"), None));
    wait(&mut engine, |p| p.sources.len() == 2).await;
    let gate = beta.calls.block(None);
    engine.set_snapshot_chains(engine.state.borrow().chains_without_balances());
    wait(&mut engine, |_| beta.calls.count() == 1).await;

    engine.select_scope(scope(Some("alpha"), Some("bob")));
    engine.set_snapshot_chains(Default::default());
    gate.notify_one();
    wait(&mut engine, |p| {
        p.collection.snapshot.is_none()
            && p.collection.scope.wallet.as_deref() == Some("bob")
            && alpha.calls.last() == ["bob"]
            && p.sources.len() == 4
    })
    .await;
    tokio::time::advance(Duration::from_millis(500)).await;
    settle().await;
    assert_eq!(beta.calls.count(), 1);
}

#[test]
fn scoped_publication_rejects_other_wallets_mixed_slots_and_partial_failures_atomically() {
    let mut p = Portfolio::default();
    assert!(p.apply_batch(
        "alpha",
        vec![
            (
                key("alpha", "alice"),
                Ok(source("alpha", "alice", 100, 100))
            ),
            (key("alpha", "bob"), Ok(source("alpha", "bob", 100, 200)))
        ]
    ));
    let before = p.total();
    for results in [
        vec![(key("alpha", "bob"), Ok(source("alpha", "alice", 101, 999)))],
        vec![(key("alpha", "bob"), Ok(source("alpha", "bob", 101, 999)))],
        vec![
            (
                key("alpha", "alice"),
                Ok(source("alpha", "alice", 101, 999)),
            ),
            (
                "alpha/snapshot".into(),
                Err(anyhow::anyhow!("missing debt")),
            ),
        ],
        {
            let mut protocol = source("alpha", "alice", 102, 999);
            protocol.source = "Protocol".into();
            vec![
                (
                    key("alpha", "alice"),
                    Ok(source("alpha", "alice", 101, 999)),
                ),
                ("alpha/alice/Protocol".into(), Ok(protocol)),
            ]
        },
    ] {
        assert!(!p.apply_scoped_batch("alpha", Some("alice"), results));
        assert_eq!(p.total(), before);
    }
    assert!(p.apply_scoped_batch(
        "alpha",
        Some("alice"),
        vec![(
            key("alpha", "alice"),
            Ok(source("alpha", "alice", 101, 300))
        )]
    ));
    assert_eq!(p.total(), 500.into());
    assert_eq!(p.sources[&key("alpha", "bob")].cursor, 100);
    assert!(p.errors.is_empty());
    assert_eq!(p.chains["alpha"].snapshot_cursor, None);
}

#[test]
fn failures_outside_the_selected_wallet_remain_visible_without_stopping_its_chart() {
    let mut p = Portfolio::default();
    p.collection
        .wallets
        .insert("alpha".into(), vec!["alice".into(), "bob".into()]);
    p.collection
        .wallets
        .insert("beta".into(), vec!["alice".into()]);
    p.collection.scope = scope(Some("alpha"), Some("alice"));
    p.errors
        .insert("beta/RPC".into(), "Paused chain failure".into());
    p.errors.insert(
        "alpha/snapshot".into(),
        "Earlier full-wallet failure".into(),
    );
    p.errors
        .insert("alpha/bob/refresh".into(), "Paused wallet failure".into());
    assert!(p.apply_scoped_batch(
        "alpha",
        Some("alice"),
        vec![(
            key("alpha", "alice"),
            Ok(source("alpha", "alice", 100, 100))
        )]
    ));
    p.sample();
    assert_eq!(p.history.len(), 1);
    assert_eq!(p.errors.len(), 3);
    p.errors
        .insert("alpha/alice/refresh".into(), "Active wallet failure".into());
    p.sample();
    assert_eq!(p.history.len(), 1);
    assert!(p.apply_scoped_batch(
        "alpha",
        Some("alice"),
        vec![(
            key("alpha", "alice"),
            Ok(source("alpha", "alice", 101, 200))
        )]
    ));
    p.sample();
    assert_eq!(p.history.len(), 2);
}
