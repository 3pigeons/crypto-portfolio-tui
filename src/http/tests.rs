use super::*;
use std::sync::Mutex;
use tokio::time::Instant;
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

pub(super) fn isolated() -> Http {
    Http {
        client: Client::new(),
        providers: Arc::new(Providers::default()),
    }
}

#[tokio::test(start_paused = true)]
async fn named_service_policies_share_origin_budgets_across_clients_and_paths() {
    let first = Http::new()
        .unwrap()
        .provider_policy(
            "https://rates.invalid/ethereum/events",
            "service-sharing-regression",
            || crate::scheduling::Endpoint::paced(1, Duration::from_millis(550)),
        )
        .unwrap();
    let second = Http::new()
        .unwrap()
        .provider_policy(
            "https://rates.invalid/avalanche/nfts?limit=100",
            "service-sharing-regression",
            || panic!("Same origin/service must reuse its budget"),
        )
        .unwrap();
    let independent = Http::new()
        .unwrap()
        .provider_policy(
            "https://rates.invalid:8443/events",
            "service-sharing-regression",
            || crate::scheduling::Endpoint::new(1),
        )
        .unwrap();
    let different_service = Http::new()
        .unwrap()
        .provider_policy(
            "https://rates.invalid/other",
            "another-service-regression",
            || crate::scheduling::Endpoint::new(1),
        )
        .unwrap();
    let start = Instant::now();
    drop(first.request("event", None).before_attempt().await);
    drop(second.request("nft", None).before_attempt().await);
    assert_eq!(start.elapsed(), Duration::from_millis(550));
    assert_eq!(first.statistics()["nft"], 1);
    drop(independent.request("other", None).before_attempt().await);
    drop(
        different_service
            .request("other", None)
            .before_attempt()
            .await,
    );
    assert_eq!(start.elapsed(), Duration::from_millis(550));
    assert!(!first.statistics().contains_key("other"));
}

#[test]
fn retry_after_preserves_long_delays_and_http_dates() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    assert_eq!(retry_after(Some("61"), 0, now), Duration::from_secs(61));
    let date = httpdate::fmt_http_date(now + Duration::from_secs(120));
    assert_eq!(retry_after(Some(&date), 0, now), Duration::from_secs(120));
    let past = httpdate::fmt_http_date(now - Duration::from_secs(60));
    assert_eq!(retry_after(Some(&past), 0, now), Duration::from_secs(1));
    assert_eq!(retry_after(Some("invalid"), 2, now), Duration::from_secs(4));
    assert_eq!(retry_after(None, 1, now), Duration::from_secs(2));
    assert_eq!(
        retry_after(Some("18446744073709551615"), 0, now),
        Duration::from_secs(1)
    );
    assert_eq!(retry_after(Some("0"), 0, now), Duration::from_secs(1));
}

#[tokio::test]
async fn independent_clients_share_provider_budgets_without_retaining_url_secrets() {
    let a = Http::new().unwrap();
    let b = Http::new().unwrap();
    assert!(Arc::ptr_eq(&a.providers, &b.providers));
    let request = a
        .client
        .get("https://user:password@rpc.example/private-key?token=secret")
        .build()
        .unwrap();
    let provider = a
        .providers
        .endpoint(request.url().origin().ascii_serialization());
    let operation = a.operation(&request, None);
    retry::feedback(
        &provider.request("http", None),
        None,
        &operation,
        Duration::from_secs(60),
        true,
        tokio::time::Instant::now(),
    )
    .await;
    let same = b.providers.endpoint("https://rpc.example".into());
    assert_eq!(same.statistics()["rate_limit_responses"], 1);
    let other = b.providers.endpoint("https://other.example".into());
    assert!(!other.statistics().contains_key("rate_limit_responses"));
    assert!(
        a.provider_policy("invalid url", "invalid", || {
            crate::scheduling::Endpoint::new(1)
        })
        .is_err()
    );
}

#[tokio::test]
async fn many_wallet_requests_are_paced_across_paths_and_clones() {
    let server = MockServer::start().await;
    let starts = Arc::new(Mutex::new(Vec::new()));
    let observed = starts.clone();
    Mock::given(method("GET"))
        .respond_with(move |_: &Request| {
            observed.lock().unwrap().push(Instant::now());
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok":true}))
                .set_delay(Duration::from_millis(600))
        })
        .expect(12)
        .mount(&server)
        .await;
    let http = isolated();
    let jobs = (0..12).map(|wallet| {
        let http = http.clone();
        let url = format!("{}/wallet/{wallet}", server.uri());
        async move { http.json(http.client.get(url)).await.unwrap() }
    });
    let start = Instant::now();
    tokio::time::timeout(
        Duration::from_secs(10),
        futures_util::future::join_all(jobs),
    )
    .await
    .expect("Queued wallet requests must make progress");
    let starts = starts.lock().unwrap();
    // Measure from before dispatch: a delayed mock-server poll cannot make
    // these lower bounds flaky by compressing observed server arrival times.
    assert!(starts[11] - start >= Duration::from_millis(1100));
    assert!(
        starts[4] - start >= Duration::from_millis(600),
        "A fifth request must await response capacity"
    );
}

#[tokio::test]
async fn throttled_probe_pauses_other_paths_but_not_other_providers_and_can_cancel() {
    let server = MockServer::start().await;
    let other = MockServer::start().await;
    Mock::given(path("/limited"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "61"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/queued"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(path("/ok"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&other)
        .await;
    let http = isolated();
    let error = http
        .json_once_with_policy(http.client.get(format!("{}/limited", server.uri())), None)
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<HttpStatusError>().unwrap().0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let queued = http.json(http.client.get(format!("{}/queued", server.uri())));
    assert!(
        tokio::time::timeout(Duration::from_millis(150), queued)
            .await
            .is_err()
    );
    http.json(http.client.get(format!("{}/ok", other.uri())))
        .await
        .unwrap();
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn transient_http_throttling_retries_through_the_shared_queue() {
    let server = MockServer::start().await;
    let attempts = std::sync::atomic::AtomicUsize::new(0);
    Mock::given(method("GET"))
        .respond_with(move |_: &Request| {
            if attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                ResponseTemplate::new(429).insert_header("Retry-After", "1")
            } else {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok":true}))
            }
        })
        .expect(2)
        .mount(&server)
        .await;
    let http = isolated();
    let start = Instant::now();
    assert_eq!(
        http.json(http.client.get(server.uri())).await.unwrap()["ok"],
        true
    );
    assert!(start.elapsed() >= Duration::from_secs(1));
}

#[tokio::test]
async fn rpc_overload_retries_centrally_but_valid_empty_results_and_permanent_errors_finish() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let server = MockServer::start().await;
    let calls = AtomicUsize::new(0);
    Mock::given(path("/rpc"))
        .respond_with(move |_: &Request| {
            if calls.fetch_add(1, Ordering::SeqCst) < 2 {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"error":{"code":429}}))
            } else {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"result":[]}))
            }
        })
        .expect(3)
        .mount(&server)
        .await;
    Mock::given(path("/denied"))
        .respond_with(ResponseTemplate::new(403))
        .expect(1)
        .mount(&server)
        .await;
    let http = isolated();
    let scope = crate::scheduling::collection::Collection::new(Default::default(), None);
    let result = scope
        .run(
            http.json(http.client.post(format!("{}/rpc", server.uri()))),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result["result"], serde_json::json!([]));
    assert_eq!(scope.progress().scheduled_requests, 1);
    assert_eq!(scope.progress().completed_requests, 1);
    assert_eq!(scope.progress().retry_attempts, 2);
    assert!(
        http.json(http.client.get(format!("{}/denied", server.uri())))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn many_wallets_learn_an_unknown_provider_limit_and_queue_until_they_succeed() {
    use std::collections::VecDeque;
    let server = MockServer::start().await;
    let starts = Mutex::new(VecDeque::<Instant>::new());
    Mock::given(method("GET"))
        .respond_with(move |_: &Request| {
            let now = Instant::now();
            let mut starts = starts.lock().unwrap();
            while starts
                .front()
                .is_some_and(|at| now.duration_since(*at) >= Duration::from_millis(500))
            {
                starts.pop_front();
            }
            if starts.len() >= 2 {
                ResponseTemplate::new(429).insert_header("retry-after", "1")
            } else {
                starts.push_back(now);
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"positions":[]}))
            }
        })
        .mount(&server)
        .await;
    let http = isolated();
    let scope = crate::scheduling::collection::Collection::new(Default::default(), None);
    let results = tokio::time::timeout(
        Duration::from_secs(30),
        scope.run(
            futures_util::future::join_all((0..20).map(|wallet| {
                http.json(http.client.get(format!("{}/wallet/{wallet}", server.uri())))
            })),
            None,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(results.iter().all(Result::is_ok));
    assert_eq!(scope.progress().scheduled_requests, 20);
    assert_eq!(scope.progress().completed_requests, 20);
    assert!(scope.progress().retry_attempts > 0);
    assert_eq!(scope.progress().active_requests, 0);
    assert_eq!(scope.progress().waiting_requests, 0);
}

#[tokio::test]
async fn throttled_operations_do_not_poison_healthy_rpc_method_pacing() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            let body: Value = request.body_json().unwrap();
            if body["method"] == "busyRead" {
                ResponseTemplate::new(429).insert_header("Retry-After", "1")
            } else {
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"jsonrpc":"2.0","id":1,"result":[]}))
            }
        })
        .mount(&server)
        .await;
    let http = isolated();
    for _ in 0..4 {
        let busy = http
            .client
            .post(server.uri())
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"busyRead","params":[]}));
        assert!(http.json_once_with_policy(busy, None).await.is_err());
        let healthy = http
            .client
            .post(server.uri())
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"balanceRead","params":[]}));
        assert_eq!(
            http.json_rpc(healthy).await.unwrap()["result"],
            serde_json::json!([])
        );
    }
    tokio::time::timeout(Duration::from_secs(8), async {
        for _ in 0..10 {
            let request = http.client.post(server.uri()).json(
                &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"balanceRead","params":[]}),
            );
            assert_eq!(
                http.json_rpc(request).await.unwrap()["result"],
                serde_json::json!([])
            );
        }
    })
    .await
    .expect("One method's overload must not impose its sending rate on healthy methods");
}

#[tokio::test]
async fn distinct_rpc_methods_relearn_one_shared_provider_limit_after_a_capacity_drop() {
    use std::collections::VecDeque;
    let server = MockServer::start().await;
    let occupied = Mutex::new(VecDeque::<Instant>::new());
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let value: Value = request.body_json().unwrap();
            let reply = ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"id":1,"jsonrpc":"2.0","result":[]}));
            if value["method"] == "warm" {
                return reply;
            }
            let now = Instant::now();
            let mut occupied = occupied.lock().unwrap();
            while occupied
                .front()
                .is_some_and(|at| now.duration_since(*at) >= Duration::from_millis(500))
            {
                occupied.pop_front();
            }
            if occupied.len() >= 2 {
                return ResponseTemplate::new(429).insert_header("Retry-After", "1");
            }
            occupied.push_back(now);
            reply.set_delay(Duration::from_millis(500))
        })
        .mount(&server)
        .await;
    let http = isolated();
    for _ in 0..64 {
        http.json(
            http.client
                .post(server.uri())
                .json(&serde_json::json!({"method":"warm","params":[]})),
        )
        .await
        .unwrap();
    }
    let policy = crate::scheduling::Endpoint::new(32);
    let requests = (0..20)
        .map(|index| {
            http.client
                .post(server.uri())
                .json(&serde_json::json!({"method":format!("read{index}"),"params":[]}))
        })
        .collect();
    let replies = tokio::time::timeout(
        Duration::from_secs(30),
        http.json_read_group(requests, &policy.request("read", None)),
    )
    .await
    .expect("Queued methods must make progress under a shared provider limit")
    .unwrap();
    assert_eq!(replies.len(), 20);
    assert!(
        replies
            .iter()
            .all(|reply| reply.value["result"] == serde_json::json!([]))
    );
}
