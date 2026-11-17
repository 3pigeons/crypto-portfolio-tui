#[path = "support/scoped_chain.rs"]
mod fixture;
use crypto_portfolio_tui::{
    model::{Portfolio, collection::CollectionScope},
    snapshots::PendingSnapshot,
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
async fn snapshots_require_new_full_wallet_publications_freeze_completed_chains_and_restore_focus()
{
    let (mut engine, alpha, beta) = started().await;
    engine.select_scope(scope(Some("alpha"), Some("alice")));
    wait(&mut engine, |p| {
        p.collection.scope.wallet.is_some()
            && alpha.calls.last() == ["alice"]
            && !p.chains["alpha"].refreshing
    })
    .await;
    let older = alpha.calls.block(Some("alice"));
    let reads = alpha.calls.count();
    engine.refresh_now();
    wait(&mut engine, |_| alpha.calls.count() > reads).await;
    let full = alpha.calls.block(None);
    let id = engine.begin_snapshot();
    let request = PendingSnapshot::after_full_refresh(&engine.state.borrow(), id);
    older.notify_one();
    wait(&mut engine, |p| {
        alpha.calls.last() == ["alice", "bob"]
            && p.collection
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.completed.contains("beta"))
    })
    .await;
    assert_eq!(request.waiting_for(&engine.state.borrow()), ["alpha"]);
    assert!(
        request
            .capture_if_ready(&engine.state.borrow())
            .unwrap()
            .is_none()
    );
    let beta_reads = beta.calls.count();
    let beta_heads = beta.calls.heads.load(Ordering::SeqCst);
    tokio::time::advance(Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(beta.calls.count(), beta_reads);
    assert_eq!(beta.calls.heads.load(Ordering::SeqCst), beta_heads);
    full.notify_one();
    wait(&mut engine, |p| request.waiting_for(p).is_empty()).await;
    let saved = request
        .capture_if_ready(&engine.state.borrow())
        .unwrap()
        .unwrap();
    assert_eq!(saved.sources.len(), 4);
    assert_eq!(
        saved.point.net_worth_usd,
        engine.state.borrow().history.back().unwrap().total_usd
    );
    assert_eq!(
        saved.point.captured_at,
        engine.state.borrow().history.back().unwrap().at
    );
    engine.finish_snapshot(id);
    wait(&mut engine, |p| {
        p.collection.snapshot.is_none()
            && p.collection.has_paused()
            && alpha.calls.last() == ["alice"]
            && !p.chains["alpha"].refreshing
    })
    .await;
    assert_eq!(beta.calls.count(), beta_reads);
}

#[tokio::test(start_paused = true)]
async fn failed_or_invalid_snapshot_batches_retry_without_freezing_the_failed_chain() {
    for invalid in [false, true] {
        let (mut engine, alpha, beta) = started().await;
        engine.select_scope(scope(Some("alpha"), None));
        wait(&mut engine, |p| {
            p.collection.scope.chain.as_deref() == Some("alpha")
        })
        .await;
        if invalid {
            beta.calls.invalid_slot.store(true, Ordering::SeqCst);
        } else {
            beta.calls.fail.store(true, Ordering::SeqCst);
        }
        let id = engine.begin_snapshot();
        let request = PendingSnapshot::after_full_refresh(&engine.state.borrow(), id);
        wait(&mut engine, |p| {
            p.errors.contains_key("beta/snapshot")
                && p.collection
                    .snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.completed.contains("alpha"))
        })
        .await;
        assert!(
            request
                .capture_if_ready(&engine.state.borrow())
                .unwrap()
                .is_none()
        );
        assert_eq!(engine.state.borrow().sources.len(), 4);
        let alpha_reads = alpha.calls.count();
        beta.calls.fail.store(false, Ordering::SeqCst);
        beta.calls.invalid_slot.store(false, Ordering::SeqCst);
        engine.refresh_now();
        wait(&mut engine, |p| request.waiting_for(p).is_empty()).await;
        assert!(
            request
                .capture_if_ready(&engine.state.borrow())
                .unwrap()
                .is_some()
        );
        assert_eq!(alpha.calls.count(), alpha_reads);
        engine.finish_snapshot(id);
    }
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_capture_restores_the_latest_selection_and_does_not_cancel_started_reads() {
    let (mut engine, alpha, beta) = started().await;
    engine.select_scope(scope(Some("alpha"), None));
    wait(&mut engine, |p| {
        p.collection.scope.chain.as_deref() == Some("alpha")
    })
    .await;
    let gate = beta.calls.block(None);
    let reads = beta.calls.count();
    let id = engine.begin_snapshot();
    wait(&mut engine, |_| beta.calls.count() > reads).await;
    engine.select_scope(scope(Some("alpha"), Some("bob")));
    engine.finish_snapshot(id);
    gate.notify_one();
    wait(&mut engine, |p| {
        p.collection.snapshot.is_none()
            && p.collection.scope.wallet.as_deref() == Some("bob")
            && alpha.calls.last() == ["bob"]
            && !p.chains["beta"].refreshing
    })
    .await;
    let reads = beta.calls.count();
    tokio::time::advance(Duration::from_millis(500)).await;
    settle().await;
    assert_eq!(beta.calls.count(), reads);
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
