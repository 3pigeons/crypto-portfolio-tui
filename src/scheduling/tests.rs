use super::*;
use anyhow::{Result, bail};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::time::Instant;

#[tokio::test(start_paused = true)]
async fn related_reads_get_a_bounded_burst_and_pay_only_for_actual_admissions() {
    let endpoint = Endpoint::paced(4, Duration::from_millis(100));
    let request = endpoint.request("read", None).burst();
    let start = Instant::now();
    for milliseconds in [0, 0, 0, 0, 100, 200, 300, 400, 500, 600] {
        drop(request.before_attempt().await);
        assert_eq!(start.elapsed(), Duration::from_millis(milliseconds));
    }
    assert_eq!(endpoint.statistics()["read"], 10);
    drop(endpoint.request("ordinary", None).before_attempt().await);
    assert_eq!(start.elapsed(), Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn overload_reduces_both_burst_and_rate_without_charging_cancelled_work() {
    let endpoint = Endpoint::adaptive(8, Duration::from_millis(100));
    let request = endpoint.request("read", None).burst();
    request.rate_limited(Duration::from_secs(2)).await;
    let start = Instant::now();
    for milliseconds in [2000, 2000, 2200, 2400] {
        drop(request.before_attempt().await);
        assert_eq!(start.elapsed(), Duration::from_millis(milliseconds));
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(1), request.before_attempt())
            .await
            .is_err()
    );
    assert_eq!(endpoint.statistics()["read"], 4);
}

#[tokio::test(start_paused = true)]
async fn a_ready_dependency_starts_without_waiting_for_unrelated_roots() -> Result<()> {
    let start = Instant::now();
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut dag = Dag::new();
    let fast = dag.task("fast", async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        Ok(String::from("typed"))
    });
    let slow = dag.task("slow", async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        Ok(7u32)
    });
    let follow = dag.after("fast child", fast.clone(), |value| {
        let events = events.clone();
        async move {
            events.lock().unwrap().push(Instant::now() - start);
            Ok(value.len())
        }
    });
    let final_node = dag.after("join", (follow, slow), |(length, number)| async move {
        Ok(*length + *number as usize)
    });
    assert!(fast.get().is_err());
    dag.run().await?;
    assert_eq!(*events.lock().unwrap(), vec![Duration::from_millis(10)]);
    assert_eq!(final_node.take()?, 12);
    assert_eq!(fast.take()?, "typed");
    Ok(())
}

#[tokio::test]
async fn duplicate_input_edges_are_deduplicated_and_ownership_is_checked() -> Result<()> {
    struct NotClone(u64);
    let mut dag = Dag::new();
    let input = dag.task("input", async { Ok(NotClone(3)) });
    let output = dag.after(
        "two references",
        (input.clone(), input.clone()),
        |(a, b)| async move { Ok(a.0 + b.0) },
    );
    dag.run().await?;
    assert_eq!(output.take()?, 6);
    let same = input.clone();
    assert_eq!(input.take()?.0, 3);
    assert!(same.take().is_err());
    Ok(())
}

#[tokio::test]
async fn invalid_graphs_fail_before_any_request_is_polled() {
    let called = Arc::new(AtomicBool::new(false));
    let mut other = Dag::new();
    let foreign = other.task("foreign", async { Ok(1) });
    let mut dag = Dag::new();
    dag.task("request", async {
        called.store(true, Ordering::SeqCst);
        Ok(())
    });
    dag.after("bad dependency", foreign, |_| async { Ok(()) });
    assert!(dag.run().await.is_err());
    assert!(!called.load(Ordering::SeqCst));
    let mut dag = Dag::new();
    dag.task("same", async {
        called.store(true, Ordering::SeqCst);
        Ok(())
    });
    dag.task("same", async { Ok(()) });
    assert!(dag.run().await.is_err());
    assert!(!called.load(Ordering::SeqCst));
}

struct Cancelled(Arc<AtomicBool>);
impl Drop for Cancelled {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[tokio::test(start_paused = true)]
async fn failure_cancels_running_work_and_never_starts_dependent_requests() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let child = Arc::new(AtomicBool::new(false));
    let mut dag = Dag::new();
    dag.task("pending", async {
        let _guard = Cancelled(cancelled.clone());
        std::future::pending::<()>().await;
        Ok(())
    });
    let failed = dag.task("failed RPC", async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        bail!("rejected")
    });
    let _: Node<()> = dag.after("must not publish", failed, |_: Arc<()>| async {
        child.store(true, Ordering::SeqCst);
        Ok(())
    });
    let error = dag.run().await.unwrap_err();
    assert!(format!("{error:#}").contains("failed RPC"));
    assert!(cancelled.load(Ordering::SeqCst));
    assert!(!child.load(Ordering::SeqCst));
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_scoped_graph_drops_requests_and_releases_endpoint_capacity() {
    let endpoint = Endpoint::new(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut dag = Dag::new();
    let node = dag.task("request", async {
        let _permit = endpoint.acquire().await;
        let _guard = Cancelled(cancelled.clone());
        std::future::pending::<()>().await;
        Ok(())
    });
    assert!(
        tokio::time::timeout(Duration::from_secs(1), dag.run())
            .await
            .is_err()
    );
    assert!(cancelled.load(Ordering::SeqCst));
    assert!(node.get().is_err());
    drop(
        tokio::time::timeout(Duration::from_millis(1), endpoint.acquire())
            .await
            .unwrap(),
    );
}

#[tokio::test(start_paused = true)]
async fn settled_branches_wait_for_nonfatal_errors_and_allow_scoped_mutable_work() {
    let mut values = Vec::new();
    let (error, count) = settle(
        ("error", async {
            Err::<(), _>(anyhow::anyhow!("unavailable"))
        }),
        ("finish", async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            values.push(1);
            values.len()
        }),
    )
    .await;
    assert!(error.is_err());
    assert_eq!(count, 1);
    assert_eq!(values, vec![1]);
}

fn scan_endpoint(concurrency: usize) -> Endpoint {
    Endpoint::with_lanes(concurrency, ["scans"])
}

#[tokio::test(start_paused = true)]
async fn cooldown_extensions_apply_to_all_methods_and_are_rechecked_on_waking() {
    let endpoint = scan_endpoint(2);
    endpoint
        .request("scan", Some("scans"))
        .rate_limited(Duration::from_secs(1))
        .await;
    let start = Instant::now();
    let (elapsed, ()) = settle(
        ("read", async {
            drop(endpoint.request("read", None).before_attempt().await);
            Instant::now() - start
        }),
        ("extension", async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            endpoint.cooldown(Duration::from_secs(2)).await;
        }),
    )
    .await;
    assert_eq!(elapsed, Duration::from_millis(2500));
    assert_eq!(endpoint.statistics()["rate_limit_responses"], 1);
    assert_eq!(endpoint.statistics()["rate_limit_backoff_ms"], 1000);
}

#[tokio::test(start_paused = true)]
async fn endpoint_clones_share_serial_capacity_and_exclusive_lanes() {
    let endpoint = scan_endpoint(1);
    let clone = endpoint.clone();
    let permit = endpoint.acquire().await;
    assert!(
        tokio::time::timeout(Duration::from_millis(10), clone.acquire())
            .await
            .is_err()
    );
    drop(permit);
    drop(
        tokio::time::timeout(Duration::from_millis(1), clone.acquire())
            .await
            .unwrap(),
    );
    let lane = endpoint.serialize("scans").await;
    assert!(
        tokio::time::timeout(Duration::from_millis(10), clone.serialize("scans"))
            .await
            .is_err()
    );
    // Holding the operation lane alone does not consume in-flight capacity.
    drop(clone.request("read", None).before_attempt().await);
    drop(lane);
    drop(clone.serialize("scans").await);
}

#[tokio::test(start_paused = true)]
async fn ordered_and_unordered_fanout_preserve_their_contracts_and_limits() {
    let active = AtomicUsize::new(0);
    let maximum = AtomicUsize::new(0);
    let (active, maximum) = (&active, &maximum);
    let jobs = || {
        (0..4u64).map(move |n| async move {
            let in_flight = active.fetch_add(1, Ordering::SeqCst) + 1;
            maximum.fetch_max(in_flight, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(10 * (4 - n))).await;
            active.fetch_sub(1, Ordering::SeqCst);
            n
        })
    };
    assert_eq!(ordered(2, jobs()).await, vec![0, 1, 2, 3]);
    assert_eq!(maximum.load(Ordering::SeqCst), 2);
    assert_eq!(unordered(4, jobs()).await, vec![3, 2, 1, 0]);
    let result = try_ordered(
        1,
        [async {
            bail!("stop");
            #[allow(unreachable_code)]
            Ok(())
        }],
    )
    .await;
    assert!(result.is_err());
}

#[tokio::test(start_paused = true)]
async fn provider_pacing_shares_capacity_across_wallets_and_releases_it_on_cancellation() {
    let endpoint = Endpoint::paced(2, Duration::from_millis(100));
    let clone = endpoint.clone();
    let start = Instant::now();
    let first = endpoint.request("wallet a", None).before_attempt().await;
    let second = clone.request("wallet b", None).before_attempt().await;
    assert_eq!(start.elapsed(), Duration::from_millis(100));
    assert!(
        tokio::time::timeout(
            Duration::from_secs(1),
            endpoint.request("wallet c", None).before_attempt()
        )
        .await
        .is_err()
    );
    drop(first);
    drop(clone.request("wallet d", None).before_attempt().await);
    drop(second);
    endpoint.cooldown(Duration::from_secs(30)).await;
    assert!(
        tokio::time::timeout(
            Duration::from_secs(1),
            endpoint.request("cancelled", None).before_attempt()
        )
        .await
        .is_err()
    );
    // A cancelled queued job consumes neither capacity nor an attempt.
    let a = endpoint.acquire().await;
    let b = endpoint.acquire().await;
    assert!(!endpoint.statistics().contains_key("cancelled"));
    assert!(!endpoint.statistics().contains_key("wallet c"));
    drop((a, b));
}

#[tokio::test(start_paused = true)]
async fn healthy_reads_recover_from_a_long_throttle_episode_without_hour_long_pacing() {
    let endpoint = Endpoint::paced(4, Duration::from_millis(100));
    let request = endpoint.request("read", None);
    for _ in 0..10 {
        drop(request.before_attempt().await);
        request.rate_limited(Duration::from_secs(1)).await;
    }
    let recovered = Instant::now();
    for _ in 0..64 {
        drop(request.before_attempt().await);
        endpoint.succeeded(Instant::now());
    }
    assert!(
        recovered.elapsed() < Duration::from_secs(180),
        "healthy reads took {:?} to recover",
        recovered.elapsed()
    );
    let previous = Instant::now();
    drop(request.before_attempt().await);
    assert_eq!(previous.elapsed(), Duration::from_millis(100));
}

#[tokio::test(start_paused = true)]
async fn rejected_recovery_probes_keep_the_new_slower_working_rate() {
    let endpoint = Endpoint::paced(4, Duration::from_millis(100));
    let request = endpoint.request("read", None);
    for _ in 0..10 {
        drop(request.before_attempt().await);
        request.rate_limited(Duration::from_secs(1)).await;
    }
    drop(request.before_attempt().await);
    endpoint.succeeded(Instant::now());
    // The service now accepts one call per minute. A faster recovery probe
    // is rejected, so that newly working rate becomes the recovery boundary.
    drop(request.before_attempt().await);
    request.rate_limited(Duration::from_secs(1)).await;
    for _ in 0..7 {
        let started = Instant::now();
        drop(request.before_attempt().await);
        assert_eq!(started.elapsed(), Duration::from_secs(60));
        endpoint.succeeded(Instant::now());
    }
}

#[tokio::test(start_paused = true)]
async fn throttling_slows_provider_starts_coalesces_a_burst_and_recovers_only_on_healthy_responses()
{
    let endpoint = Endpoint::paced(4, Duration::from_millis(100));
    let request = endpoint.request("wallets", None);
    let old = Instant::now();
    tokio::time::advance(Duration::from_millis(1)).await;
    for _ in 0..4 {
        request.rate_limited(Duration::from_secs(1)).await;
    }
    let start = Instant::now();
    drop(request.before_attempt().await);
    assert_eq!(start.elapsed(), Duration::from_secs(1));
    drop(request.before_attempt().await);
    assert_eq!(start.elapsed(), Duration::from_millis(1200));
    // Idle time and responses admitted before the failure cannot increase rate.
    tokio::time::sleep(Duration::from_secs(600)).await;
    for _ in 0..32 {
        endpoint.succeeded(old);
    }
    let before = Instant::now();
    drop(request.before_attempt().await);
    drop(request.before_attempt().await);
    assert_eq!(before.elapsed(), Duration::from_millis(200));
    for _ in 0..8 {
        endpoint.succeeded(Instant::now());
    }
    // Previously reserved starts retain their sending interval.
    drop(request.before_attempt().await);
    let recovered = Instant::now();
    drop(request.before_attempt().await);
    assert_eq!(recovered.elapsed(), Duration::from_millis(100));
    for _ in 0..10 {
        request.rate_limited(Duration::from_secs(1)).await;
        drop(request.before_attempt().await);
        endpoint.succeeded(Instant::now());
    }
    let slow = Instant::now();
    drop(request.before_attempt().await);
    assert_eq!(slow.elapsed(), Duration::from_millis(3200));
}

#[tokio::test(start_paused = true)]
async fn combined_admission_preserves_stricter_spacing_after_a_provider_cooldown() {
    let provider = Endpoint::paced(4, Duration::from_millis(100));
    let adapter = Endpoint::paced(8, Duration::from_millis(550));
    provider.cooldown(Duration::from_secs(10)).await;
    let start = Instant::now();
    let mut times = unordered(
        3,
        (0..3).map(|_| async {
            let policy = adapter.request("scan", None);
            drop(
                provider
                    .request("http", None)
                    .before_attempt_with(Some(&policy))
                    .await,
            );
            start.elapsed()
        }),
    )
    .await;
    times.sort();
    assert_eq!(
        times,
        [
            Duration::from_secs(10),
            Duration::from_millis(10_550),
            Duration::from_millis(11_100)
        ]
    );
    assert_eq!(provider.statistics()["http"], 3);
    assert_eq!(adapter.statistics()["scan"], 3);
}

#[tokio::test(start_paused = true)]
async fn a_full_adapter_budget_does_not_consume_provider_capacity_or_attempts() {
    let provider = Endpoint::paced(1, Duration::from_millis(100));
    let adapter = Endpoint::new(1);
    let held = adapter.acquire().await;
    let policy = adapter.request("limited service", None);
    assert!(
        tokio::time::timeout(
            Duration::from_secs(1),
            provider
                .request("http", None)
                .before_attempt_with(Some(&policy))
        )
        .await
        .is_err()
    );
    assert!(provider.statistics().is_empty());
    assert!(adapter.statistics().is_empty());
    drop(
        provider
            .request("other service", None)
            .before_attempt()
            .await,
    );
    drop(held);
    drop(
        provider
            .request("http", None)
            .before_attempt_with(Some(&policy))
            .await,
    );
    assert_eq!(adapter.statistics()["limited service"], 1);
}

#[tokio::test(start_paused = true)]
async fn adaptive_concurrency_grows_to_the_ceiling_and_coalesces_an_overload_burst() {
    let endpoint = Endpoint::adaptive(8, Duration::from_millis(100));
    assert_eq!(endpoint.request("read", None).capacity(), 4);
    for _ in 0..64 {
        endpoint.succeeded(Instant::now());
    }
    assert_eq!(endpoint.request("read", None).capacity(), 8);
    for _ in 0..4 {
        endpoint
            .request("read", None)
            .rate_limited(Duration::from_secs(1))
            .await;
    }
    assert_eq!(endpoint.request("read", None).capacity(), 4);
    tokio::time::advance(Duration::from_secs(1)).await;
    for _ in 0..8 {
        endpoint.succeeded(Instant::now());
    }
    assert_eq!(endpoint.request("read", None).capacity(), 5);
}

#[tokio::test(start_paused = true)]
async fn transport_failures_delay_retries_without_reducing_learned_throughput() {
    let endpoint = Endpoint::adaptive(8, Duration::from_millis(100));
    for _ in 0..64 {
        endpoint.succeeded(Instant::now());
    }
    let request = endpoint.request("read", None);
    for _ in 0..10 {
        request.backoff(Duration::from_secs(2), false).await;
        drop(request.before_attempt().await);
    }
    assert_eq!(request.capacity(), 8);
    let start = Instant::now();
    drop(request.before_attempt().await);
    assert_eq!(start.elapsed(), Duration::from_millis(100));
    assert_eq!(endpoint.statistics()["transient_failures"], 10);
    assert!(!endpoint.statistics().contains_key("rate_limit_responses"));
}

#[tokio::test(start_paused = true)]
async fn late_failures_coalesce_but_new_rejected_admissions_reduce_throughput_again() {
    let endpoint = Endpoint::adaptive(8, Duration::from_millis(100));
    let request = endpoint.request("read", None);
    let admitted_at = Instant::now();
    for _ in 0..6 {
        request
            .backoff_since(Duration::from_secs(1), true, admitted_at)
            .await;
        drop(request.before_attempt().await);
    }
    assert_eq!(request.capacity(), 2);
    let start = Instant::now();
    drop(request.before_attempt().await);
    assert_eq!(start.elapsed(), Duration::from_millis(200));
    endpoint.succeeded(Instant::now());
    request.rate_limited(Duration::from_secs(1)).await;
    assert_eq!(request.capacity(), 1);
    drop(request.before_attempt().await);
    let start = Instant::now();
    drop(request.before_attempt().await);
    assert_eq!(start.elapsed(), Duration::from_millis(200));
}

#[tokio::test(start_paused = true)]
async fn concurrency_only_adapters_do_not_add_an_independent_rate_controller() {
    let adapter = Endpoint::new(1);
    let request = adapter.request("read", None);
    for _ in 0..4 {
        request.rate_limited(Duration::from_secs(1)).await;
        drop(request.before_attempt().await);
        adapter.succeeded(Instant::now());
    }
    let start = Instant::now();
    drop(request.before_attempt().await);
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(request.capacity(), 1);
}

#[tokio::test]
async fn ordered_fanout_refills_after_any_completion_and_reports_later_errors_promptly() {
    let release = tokio::sync::Notify::new();
    for fallible in [false, true] {
        let jobs = (0..10).map(|index| {
            let release = &release;
            async move {
                if index == 0 {
                    release.notified().await;
                }
                if index == 9 {
                    release.notify_one();
                }
                Ok(index)
            }
        });
        let result = tokio::time::timeout(Duration::from_secs(1), async {
            if fallible {
                try_ordered(2, jobs).await.unwrap()
            } else {
                ordered(2, jobs)
                    .await
                    .into_iter()
                    .collect::<anyhow::Result<Vec<_>>>()
                    .unwrap()
            }
        })
        .await
        .expect("A slow first member cannot prevent later queued work from starting");
        assert_eq!(result, (0..10).collect::<Vec<_>>());
    }
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        try_ordered(
            2,
            (0..2).map(|index| async move {
                if index == 0 {
                    std::future::pending::<()>().await;
                }
                anyhow::bail!("Permanent error after a stalled member");
                #[allow(unreachable_code)]
                Ok(())
            }),
        ),
    )
    .await
    .expect("An error must cancel stalled earlier members");
    assert!(result.unwrap_err().to_string().contains("Permanent error"));
}

#[tokio::test(start_paused = true)]
async fn origin_and_operation_congestion_recover_independently_with_shared_origin_protection() {
    let origin = Endpoint::origin(32, Duration::from_millis(100));
    let operation = Endpoint::adaptive(32, Duration::ZERO);
    assert_eq!(operation.request("read", None).capacity(), 4);
    for _ in 0..4 {
        operation.succeeded(Instant::now());
    }
    assert_eq!(operation.request("read", None).capacity(), 8);
    for _ in 0..8 {
        operation.succeeded(Instant::now());
    }
    assert_eq!(operation.request("read", None).capacity(), 16);
    origin
        .request("http", None)
        .rate_limited(Duration::from_secs(1))
        .await;
    operation
        .request("read", None)
        .rate_limited(Duration::from_secs(1))
        .await;
    assert_eq!(origin.request("http", None).capacity(), 2);
    assert_eq!(operation.request("read", None).capacity(), 8);
    tokio::time::advance(Duration::from_secs(1)).await;
    for _ in 0..8 {
        operation.succeeded(Instant::now());
    }
    assert_eq!(operation.request("read", None).capacity(), 9);
}

#[tokio::test(start_paused = true)]
async fn changing_pacing_preserves_token_debt_and_wakes_queued_admissions() {
    let endpoint = Endpoint::paced(4, Duration::ZERO);
    let request = endpoint.request("read", None).burst();
    request.rate_limited(Duration::ZERO).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(request.before_attempt().await);
    }
    drop(held.pop());
    let began = Instant::now();
    let queued = tokio::spawn({
        let endpoint = endpoint.clone();
        async move {
            let permit = endpoint
                .request("queued", None)
                .burst()
                .before_attempt()
                .await;
            drop(permit);
            Instant::now()
        }
    });
    tokio::task::yield_now().await;
    endpoint.succeeded(Instant::now());
    assert_eq!(queued.await.unwrap() - began, Duration::from_millis(50));
    drop(held);

    let endpoint = Endpoint::paced(4, Duration::from_secs(1));
    let request = endpoint.request("limited", None).burst();
    for _ in 0..4 {
        drop(request.before_attempt().await);
    }
    request.rate_limited(Duration::from_secs(1)).await;
    let began = Instant::now();
    drop(request.before_attempt().await);
    assert_eq!(
        began.elapsed(),
        Duration::from_secs(2),
        "Reducing rate must not create extra burst credit"
    );
}
