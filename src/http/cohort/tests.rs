use super::*;
use crate::scheduling::Endpoint;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};

#[tokio::test]
async fn cancellation_releases_all_slots_after_every_group_member_has_started() {
    let server = MockServer::builder().start().await;
    let arrivals = Arc::new(AtomicUsize::new(0));
    let all_received = Arc::new(tokio::sync::Notify::new());
    let (count, notify) = (arrivals.clone(), all_received.clone());
    Mock::given(method("POST"))
        .respond_with(move |_: &Request| {
            if count.fetch_add(1, Ordering::SeqCst) == 2 {
                notify.notify_one();
            }
            ResponseTemplate::new(200).set_delay(Duration::from_secs(3600))
        })
        .mount(&server)
        .await;
    let http = Http::new().unwrap();
    let adapter = Endpoint::new(3);
    let (client, budget, url) = (http.clone(), adapter.clone(), server.uri());
    let task = tokio::spawn(async move {
        let requests = (0..3)
            .map(|id| client.client.post(&url).json(&json!({"id":id})))
            .collect();
        client
            .json_read_group(requests, &budget.request("read", None))
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), all_received.notified())
        .await
        .unwrap();
    assert_eq!(arrivals.load(Ordering::SeqCst), 3);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let provider = http
        .provider_policy(&server.uri(), "http", || panic!("Provider already exists"))
        .unwrap();
    assert_eq!(provider.statistics()["http"], 3);
    assert_eq!(adapter.statistics()["read"], 3);
    // All slots are immediately available again, including both budgets.
    let permits = tokio::time::timeout(Duration::from_secs(1), async {
        let mut permits = Vec::new();
        for _ in 0..4 {
            permits.push(provider.acquire().await);
        }
        for _ in 0..3 {
            permits.push(adapter.acquire().await);
        }
        permits
    })
    .await
    .unwrap();
    drop(permits);
}

#[tokio::test]
async fn every_throttled_member_updates_shared_budgets_and_retries_on_its_own() {
    let server = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    Mock::given(method("POST"))
        .respond_with(move |_: &Request| {
            if observed.fetch_add(1, Ordering::SeqCst) < 3 {
                ResponseTemplate::new(429).insert_header("retry-after", "1")
            } else {
                ResponseTemplate::new(200).set_body_json(json!({"ok":true}))
            }
        })
        .expect(6)
        .mount(&server)
        .await;
    let http = crate::http::tests::isolated();
    let adapter = Endpoint::new(3);
    let requests = (0..3)
        .map(|id| http.client.post(server.uri()).json(&json!({"id":id})))
        .collect();
    let replies = http
        .json_read_group(requests, &adapter.request("read", None))
        .await
        .unwrap();
    assert_eq!(replies.len(), 3);
    assert!(replies.iter().all(|reply| reply.value["ok"] == true));
    let provider = http
        .provider_policy(&server.uri(), "http", || panic!("Provider already exists"))
        .unwrap();
    for budget in [&provider, &adapter] {
        assert_eq!(budget.statistics()["rate_limit_responses"], 3);
        assert_eq!(budget.statistics()["rate_limit_backoff_ms"], 3_000);
    }
}

#[tokio::test]
async fn ten_members_finish_without_a_four_member_barrier_and_keep_input_order() {
    exercise_ten_member_group(false).await;
}

#[tokio::test]
async fn healthy_feedback_allows_a_correlated_group_larger_than_eight_in_flight() {
    exercise_ten_member_group(true).await;
}

async fn exercise_ten_member_group(warm: bool) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let maximum = Arc::new(AtomicUsize::new(0));
    let release_first = Arc::new(tokio::sync::Notify::new());
    let (count, running, peak) = (seen.clone(), active.clone(), maximum.clone());
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (count, running, peak, release) = (
                count.clone(),
                running.clone(),
                peak.clone(),
                release_first.clone(),
            );
            tokio::spawn(async move {
                let mut headers = Vec::new();
                while !headers.ends_with(b"\r\n\r\n") {
                    headers.push(socket.read_u8().await.unwrap());
                }
                let first = std::str::from_utf8(&headers)
                    .unwrap()
                    .lines()
                    .next()
                    .unwrap();
                let id: usize = first
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .trim_start_matches('/')
                    .parse()
                    .unwrap();
                let ready = release.notified();
                tokio::pin!(ready);
                ready.as_mut().enable();
                if id != 0 {
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    let arrived = count.fetch_add(1, Ordering::SeqCst) + 1;
                    if warm {
                        if arrived == 10 {
                            release.notify_waiters();
                        } else {
                            ready.as_mut().await;
                        }
                    }
                }
                // The first response cannot finish until the tenth request
                // arrives. A barrier between groups of four would deadlock.
                if !warm {
                    if id == 1 {
                        ready.as_mut().await;
                    }
                    if id == 10 {
                        release.notify_one();
                    }
                }
                let body = format!("{{\"id\":{id}}}");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                if id != 0 {
                    running.fetch_sub(1, Ordering::SeqCst);
                }
            });
        }
    });
    let http = crate::http::tests::isolated();
    let policy = crate::scheduling::Endpoint::new(if warm { 32 } else { 8 });
    if warm {
        for _ in 0..64 {
            http.json_with_policy(
                http.client.get(format!("{url}/0")),
                Some(&policy.request("snapshot", None)),
            )
            .await
            .unwrap();
        }
    }
    let requests = (1..=10)
        .map(|id| http.client.get(format!("{url}/{id}")))
        .collect();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        http.json_read_group(requests, &policy.request("snapshot", None)),
    )
    .await
    .unwrap()
    .unwrap();
    server.abort();
    assert_eq!(seen.load(Ordering::SeqCst), 10);
    if warm {
        assert_eq!(maximum.load(Ordering::SeqCst), 10);
    } else {
        assert!(maximum.load(Ordering::SeqCst) <= 4);
    }
    assert_eq!(
        result
            .iter()
            .map(|v| v.value["id"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        (1..=10).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn independent_api_reads_retry_only_the_failed_member() {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use wiremock::matchers::path;
    let server = MockServer::start().await;
    let rejected = Arc::new(AtomicBool::new(false));
    let pending = rejected.clone();
    let reads = Arc::new(Mutex::new(Vec::<bool>::new()));
    let observed = reads.clone();
    Mock::given(path("/first"))
        .respond_with(move |_: &wiremock::Request| {
            let retry = pending.load(Ordering::SeqCst);
            observed.lock().unwrap().push(retry);
            ResponseTemplate::new(200).set_body_json(json!({"value":if retry {200}else{100}}))
        })
        .mount(&server)
        .await;
    Mock::given(path("/second"))
        .respond_with(move |_: &wiremock::Request| {
            if !rejected.swap(true, Ordering::SeqCst) {
                ResponseTemplate::new(429).insert_header("Retry-After", "1")
            } else {
                ResponseTemplate::new(200).set_body_json(json!({"value":300}))
            }
        })
        .mount(&server)
        .await;
    let http = crate::http::tests::isolated();
    let policy = Endpoint::new(1);
    let values = http
        .json_read_group(
            vec![
                http.client.get(format!("{}/first", server.uri())),
                http.client.get(format!("{}/second", server.uri())),
            ],
            &policy.request("read", None),
        )
        .await
        .unwrap();
    assert_eq!(values[0].value["value"], 100);
    assert_eq!(values[1].value["value"], 300);
    assert_eq!(*reads.lock().unwrap(), vec![false]);
}

#[tokio::test]
async fn a_failed_group_counts_sent_requests_without_counting_cancelled_members() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403))
        .expect(1)
        .mount(&server)
        .await;
    let http = crate::http::tests::isolated();
    let policy = Endpoint::new(1);
    let requests = (0..10).map(|_| http.client.get(server.uri())).collect();
    assert!(
        http.json_read_group(requests, &policy.request("read", None))
            .await
            .is_err()
    );
    assert_eq!(policy.statistics()["read"], 1);
    let origin = reqwest::Url::parse(&server.uri())
        .unwrap()
        .origin()
        .ascii_serialization();
    assert_eq!(http.providers.endpoint(origin).statistics()["http"], 1);
}

#[tokio::test]
async fn a_large_group_learns_an_unknown_rate_limit_without_reserving_cancelled_members() {
    use std::sync::{Mutex, atomic::AtomicBool};
    let server = MockServer::start().await;
    let starts = Arc::new(Mutex::new(Vec::<tokio::time::Instant>::new()));
    let rejected = Arc::new(AtomicBool::new(false));
    let (seen, limited) = (starts.clone(), rejected.clone());
    Mock::given(method("GET"))
        .respond_with(move |request: &wiremock::Request| {
            let now = tokio::time::Instant::now();
            let mut times = seen.lock().unwrap();
            let recent = times
                .iter()
                .filter(|at| now.duration_since(**at) < Duration::from_millis(100))
                .count();
            if recent >= 2 {
                limited.store(true, Ordering::SeqCst);
                return ResponseTemplate::new(429).insert_header("Retry-After", "1");
            }
            times.push(now);
            ResponseTemplate::new(200)
                .set_body_json(json!({"fresh_attempt":limited.load(Ordering::SeqCst),"id":request.url.path().trim_start_matches('/').parse::<usize>().unwrap()}))
        })
        .mount(&server)
        .await;
    let http = crate::http::tests::isolated();
    let policy = Endpoint::new(8);
    let requests = (0..20)
        .map(|id| http.client.get(format!("{}/{id}", server.uri())))
        .collect();
    let values = tokio::time::timeout(
        Duration::from_secs(15),
        http.json_read_group(requests, &policy.request("read", None)),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(rejected.load(Ordering::SeqCst));
    assert_eq!(values.len(), 20);
    assert!(
        values
            .iter()
            .any(|value| value.value["fresh_attempt"] == false)
    );
    assert!(
        values
            .iter()
            .any(|value| value.value["fresh_attempt"] == true)
    );
    assert_eq!(
        values
            .iter()
            .map(|value| value.value["id"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        (0..20).collect::<Vec<_>>()
    );
    assert!(
        values
            .iter()
            .all(|value| value.at <= jiff::Timestamp::now())
    );
    assert!(policy.statistics()["rate_limit_responses"] > 0);
    assert!(policy.statistics()["read"] < 40);
}
