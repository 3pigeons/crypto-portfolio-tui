use super::*;

#[tokio::test(start_paused = true)]
async fn calibration_is_unbounded_and_only_explicit_success_teaches_the_baseline() {
    let baseline = Baseline::default();
    let scope = baseline.begin(CollectionConfig::default());
    assert_eq!(scope.progress().budget_seconds, None);
    scope
        .run(tokio::time::sleep(Duration::from_secs(1200)), None)
        .await
        .unwrap();
    assert_eq!(
        baseline
            .begin(CollectionConfig::default())
            .progress()
            .budget_seconds,
        None
    );
    baseline.record(scope.elapsed());
    assert_eq!(
        baseline
            .begin(CollectionConfig::default())
            .progress()
            .budget_seconds,
        Some(2400)
    );
    baseline.record(Duration::from_secs(2));
    assert_eq!(
        baseline
            .begin(CollectionConfig::default())
            .progress()
            .budget_seconds,
        Some(2400)
    );
    baseline.reset();
    assert_eq!(
        baseline
            .begin(CollectionConfig::default())
            .progress()
            .budget_seconds,
        None
    );
}

#[tokio::test(start_paused = true)]
async fn learned_deadline_cancels_work_and_completion_cannot_race_past_it() {
    let baseline = Baseline::default();
    baseline.record(Duration::from_secs(20));
    let scope = baseline.begin(CollectionConfig::default());
    assert_eq!(scope.progress().budget_seconds, Some(60));
    let error = scope
        .run(
            async {
                let read = Read::new();
                let _attempt = read.attempt(false).unwrap();
                tokio::time::sleep(Duration::from_secs(100)).await;
                read.completed();
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("learned deadline"));
    assert_eq!(scope.progress().active_requests, 0);
    assert_eq!(scope.progress().completed_requests, 0);
    let scope = Collection::new(CollectionConfig::default(), Some(Duration::from_secs(1)));
    assert!(
        scope
            .run(tokio::time::sleep(Duration::from_secs(1)), None)
            .await
            .is_err()
    );
}

#[tokio::test(start_paused = true)]
async fn retry_limit_is_shared_and_wait_cancellation_clears_telemetry() {
    let scope = Collection::new(
        CollectionConfig {
            maximum_retries: 2,
            ..Default::default()
        },
        None,
    );
    scope
        .run(
            async {
                for _ in 0..2 {
                    let read = Read::new();
                    drop(read.attempt(false).unwrap());
                    drop(read.attempt(true).unwrap());
                    read.completed();
                }
                assert!(Read::new().attempt(true).is_err());
                let quota = Wait::new();
                let capacity = Wait::new();
                quota.admission(tokio::time::Instant::now() + Duration::from_secs(100));
                assert_eq!(current().unwrap().progress().quota_wait_seconds, 100);
                drop(quota);
                assert_eq!(current().unwrap().progress().waiting_requests, 1);
                assert_eq!(current().unwrap().progress().quota_wait_seconds, 0);
                drop(capacity);
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(scope.progress().completed_requests, 2);
    assert_eq!(scope.progress().retry_attempts, 2);
    assert_eq!(scope.progress().waiting_requests, 0);
}

#[tokio::test(start_paused = true)]
async fn independent_scopes_do_not_share_baselines_or_progress() {
    let first = Baseline::default();
    let second = Baseline::default();
    first.record(Duration::from_secs(20));
    let a = first.begin(CollectionConfig::default());
    let b = second.begin(CollectionConfig::default());
    let (a_result, b_result) = tokio::join!(
        a.run(tokio::time::sleep(Duration::from_secs(100)), None),
        b.run(
            async {
                tokio::time::sleep(Duration::from_secs(100)).await;
                Read::new().completed();
            },
            None
        )
    );
    assert!(a_result.is_err());
    assert!(b_result.is_ok());
    assert_eq!(a.progress().completed_requests, 0);
    assert_eq!(b.progress().completed_requests, 1);
}

#[tokio::test(start_paused = true)]
async fn response_times_preserve_actual_receipts_without_an_acquisition_cutoff() {
    let (_, times) = ResponseTimes::collect(async {
        tokio::time::sleep(Duration::from_secs(40)).await;
        observed();
    })
    .await;
    let receipt = times.first().unwrap();
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(times.first().unwrap(), receipt);
}

#[tokio::test(start_paused = true)]
async fn identity_and_sibling_scopes_keep_independent_receipts() {
    let (_, times) = ResponseTimes::collect(async {
        ResponseTimes::identity(async {
            observed();
            tokio::time::sleep(Duration::from_secs(40)).await;
        })
        .await;
        observed();
    })
    .await;
    assert!(times.first().is_ok());
    assert!(ResponseTimes::default().first().is_err());
}

#[tokio::test(start_paused = true)]
async fn shared_collection_timing_cancels_stalled_api_work_after_admission() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Cancelled(Arc<AtomicBool>);
    impl Drop for Cancelled {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let scope = Collection::new(CollectionConfig::default(), Some(Duration::from_secs(1)));
    let started = tokio::time::Instant::now();
    let result = scope
        .run(
            ResponseTimes::collect(async {
                let _cancelled = Cancelled(cancelled.clone());
                let waiting = Wait::new();
                tokio::time::sleep(Duration::from_secs(40)).await;
                drop(waiting);
                observed();
                tokio::time::sleep(Duration::from_secs(100)).await;
            }),
            None,
        )
        .await;
    assert!(result.is_err());
    assert!(cancelled.load(Ordering::SeqCst));
    assert!(started.elapsed() >= Duration::from_secs(41));
    assert!(started.elapsed() < Duration::from_secs(42));
}

#[tokio::test(start_paused = true)]
async fn controller_waits_extend_the_shared_work_allowance_once() {
    let scope = Collection::new(CollectionConfig::default(), Some(Duration::from_secs(1)));
    scope
        .run(
            async {
                let a = Wait::new();
                let b = Wait::new();
                tokio::time::sleep(Duration::from_secs(60)).await;
                drop(a);
                drop(b);
                assert_eq!(current().unwrap().progress().budget_seconds, Some(61));
                tokio::time::sleep(Duration::from_millis(100)).await;
            },
            None,
        )
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn nested_receipt_observers_are_independent() {
    let (_, outer) = ResponseTimes::collect(async {
        let (_, nested) = ResponseTimes::collect(async {
            tokio::time::sleep(Duration::from_secs(100)).await;
            observed();
        })
        .await;
        assert!(nested.first().is_ok());
    })
    .await;
    assert!(outer.first().is_err());
}

#[tokio::test(start_paused = true)]
async fn productive_large_collections_extend_the_deadline_but_stalled_work_is_cancelled() {
    let scope = Collection::new(CollectionConfig::default(), Some(Duration::from_secs(1)));
    scope
        .run(
            async {
                for _ in 0..20 {
                    let read = Read::new();
                    let attempt = read.attempt(false).unwrap();
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    read.completed();
                    drop(attempt);
                }
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(scope.progress().completed_requests, 20);
    assert_eq!(scope.elapsed(), Duration::from_secs(8));
    assert_eq!(scope.progress().budget_seconds, Some(9));
    let stalled = Collection::new(CollectionConfig::default(), Some(Duration::from_secs(1)));
    assert!(
        stalled
            .run(
                async {
                    Read::new().completed();
                    std::future::pending::<()>().await;
                },
                None
            )
            .await
            .is_err()
    );
}
