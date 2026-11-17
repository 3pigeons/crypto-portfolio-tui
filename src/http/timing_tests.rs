use super::*;
use crate::{config::CollectionConfig, scheduling::collection::Collection};
use std::time::Duration;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

#[tokio::test]
async fn request_timeout_excludes_admission_and_completion_counts_consumed_responses() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok":true})))
        .mount(&server)
        .await;
    let http = tests::isolated();
    let origin = reqwest::Url::parse(&server.uri())
        .unwrap()
        .origin()
        .ascii_serialization();
    http.providers
        .endpoint(origin)
        .request("http", None)
        .rate_limited(Duration::from_millis(1200))
        .await;
    let scope = Collection::new(CollectionConfig::default(), None);
    let result = scope
        .run(
            http.json(
                http.client
                    .get(server.uri())
                    .timeout(Duration::from_millis(500)),
            ),
            None,
        )
        .await
        .unwrap();
    result.unwrap();
    assert_eq!(scope.progress().completed_requests, 1);
    assert_eq!(scope.progress().active_requests, 0);
    assert_eq!(scope.progress().waiting_requests, 0);
}

#[tokio::test]
async fn rpc_errors_never_count_as_progress_or_a_successful_freshness_sample() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"error":{"code":429}})),
        )
        .mount(&server)
        .await;
    let http = tests::isolated();
    let scope = Collection::new(CollectionConfig::default(), None);
    let (result, window) = crate::scheduling::collection::ResponseTimes::collect(scope.run(
        http.json_once_with_policy(http.client.post(server.uri()), None),
        None,
    ))
    .await;
    result.unwrap().unwrap();
    assert_eq!(scope.progress().completed_requests, 0);
    assert!(window.first().is_err());
}

#[tokio::test]
async fn request_timeouts_are_fixed_and_adapter_overrides_remain_explicit() {
    let http = tests::isolated();
    let request = http
        .client
        .get("http://fixture.invalid/accounts")
        .build()
        .unwrap();
    assert_eq!(http.request_timeout(&request), Duration::from_secs(30));
    let scope = Collection::new(
        CollectionConfig {
            request_timeout_seconds: 45,
            ..Default::default()
        },
        None,
    );
    scope
        .run(
            async {
                assert_eq!(http.request_timeout(&request), Duration::from_secs(45));
                let request = http
                    .client
                    .get("http://fixture.invalid/accounts")
                    .timeout(Duration::from_secs(10))
                    .build()
                    .unwrap();
                assert_eq!(http.request_timeout(&request), Duration::from_secs(10));
            },
            None,
        )
        .await
        .unwrap();
}

// Headers arrive immediately; only the first response body stalls. This
// reproduces timeouts that used to bypass the HTTP retry loop entirely.
async fn streaming_server(
    stalled_attempts: usize,
) -> (
    String,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let task = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let observed = observed.clone();
            tokio::spawn(async move {
                let mut buffer = [0; 1024];
                let mut headers = Vec::new();
                while !headers.ends_with(b"\r\n\r\n") {
                    headers.push(socket.read_u8().await.unwrap());
                }
                let attempt = observed.fetch_add(1, Ordering::SeqCst);
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{",
                    )
                    .await
                    .unwrap();
                if attempt < stalled_attempts {
                    // Let the client cancel rather than racing a server sleep.
                    while socket.read(&mut buffer).await.unwrap_or(0) > 0 {}
                } else {
                    socket.write_all(b"\"ok\":true}").await.unwrap();
                }
            });
        }
    });
    (url, count, task)
}

#[tokio::test]
async fn body_timeout_retries_one_logical_read_and_only_complete_body_marks_freshness() {
    use std::sync::atomic::Ordering;
    let (url, count, server) = streaming_server(1).await;
    let http = tests::isolated();
    let scope = Collection::new(CollectionConfig::default(), None);
    let (result, window) = crate::scheduling::collection::ResponseTimes::collect(scope.run(
        http.json(http.client.get(url).timeout(Duration::from_secs(1))),
        None,
    ))
    .await;
    let result = result.unwrap().unwrap();
    assert!(window.first().is_ok());
    server.abort();
    assert_eq!(result["ok"], true);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(scope.progress().scheduled_requests, 1);
    assert_eq!(scope.progress().completed_requests, 1);
    assert_eq!(scope.progress().retry_attempts, 1);
    assert_eq!(scope.progress().active_requests, 0);
    assert_eq!(scope.progress().waiting_requests, 0);
}

#[tokio::test]
async fn single_attempt_probe_does_not_retry_a_body_timeout_or_count_it_as_success() {
    use std::sync::atomic::Ordering;
    let (url, count, server) = streaming_server(1).await;
    let http = tests::isolated();
    let scope = Collection::new(CollectionConfig::default(), None);
    let (result, window) = crate::scheduling::collection::ResponseTimes::collect(scope.run(
        http.json_once_with_policy(http.client.get(url).timeout(Duration::from_secs(1)), None),
        None,
    ))
    .await;
    let result = result.unwrap();
    assert!(window.first().is_err());
    server.abort();
    assert!(result.is_err());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(scope.progress().completed_requests, 0);
    assert_eq!(scope.progress().retry_attempts, 0);
}

#[tokio::test]
async fn complete_invalid_json_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{invalid"))
        .expect(1)
        .mount(&server)
        .await;
    let http = tests::isolated();
    assert!(
        http.json(http.client.get(server.uri()))
            .await
            .unwrap_err()
            .to_string()
            .contains("Invalid upstream JSON")
    );
}

#[tokio::test]
async fn repeated_body_timeouts_stop_after_three_attempts_and_release_capacity() {
    use std::sync::atomic::Ordering;
    let (url, count, server) = streaming_server(3).await;
    let http = tests::isolated();
    let scope = Collection::new(CollectionConfig::default(), None);
    let result = scope
        .run(
            http.json(http.client.get(&url).timeout(Duration::from_secs(1))),
            None,
        )
        .await
        .unwrap();
    assert!(result.is_err());
    assert_eq!(count.load(Ordering::SeqCst), 3);
    assert_eq!(scope.progress().completed_requests, 0);
    assert_eq!(scope.progress().retry_attempts, 2);
    assert_eq!(scope.progress().active_requests, 0);
    http.json(http.client.get(url).timeout(Duration::from_secs(1)))
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn binary_body_timeouts_share_retries_and_completion_waits_for_protocol_validation() {
    use std::sync::atomic::Ordering;
    let (url, count, server) = streaming_server(1).await;
    let http = tests::isolated();
    let scope = Collection::new(CollectionConfig::default(), None);
    let (result, receipts) = crate::scheduling::collection::ResponseTimes::collect(scope.run(
        async {
            let (_, bytes, mut permits) = http
                .send_with_policy(
                    http.client.get(url).timeout(Duration::from_secs(1)),
                    None,
                    64,
                )
                .await?;
            assert_eq!(scope.progress().completed_requests, 0);
            assert_eq!(bytes, b"{\"ok\":true}");
            permits.completed();
            Ok::<_, anyhow::Error>(bytes)
        },
        None,
    ))
    .await;
    assert!(result.unwrap().is_ok());
    assert!(receipts.first().is_ok());
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(scope.progress().scheduled_requests, 1);
    assert_eq!(scope.progress().retry_attempts, 1);
    assert_eq!(scope.progress().completed_requests, 1);
    assert_eq!(scope.progress().active_requests, 0);
    server.abort();
}

#[tokio::test]
async fn binary_body_size_limits_reject_headers_and_chunked_growth_without_retrying() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for chunked in [false, true] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                headers.push(socket.read_u8().await.unwrap());
            }
            let body = if chunked {
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n6\r\nabcdef\r\n0\r\n\r\n"
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabcdef"
            };
            socket.write_all(body.as_bytes()).await.unwrap();
        });
        let http = tests::isolated();
        let scope = Collection::new(CollectionConfig::default(), None);
        let result = scope
            .run(http.send_with_policy(http.client.get(url), None, 5), None)
            .await
            .unwrap();
        assert!(result.err().unwrap().is::<BodyTooLarge>());
        assert_eq!(scope.progress().retry_attempts, 0);
        assert_eq!(scope.progress().completed_requests, 0);
        assert_eq!(scope.progress().active_requests, 0);
        server.await.unwrap();
    }
}
