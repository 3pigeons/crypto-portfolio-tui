//! Public-host routing is overridden to a local server; no public RPC calls.
//! Dedicated listeners keep process-wide quotas out of pooled mock-server reuse.
use super::*;
use crate::config::ThruConfig;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};

fn reader(server: &MockServer) -> Thru {
    let config: ThruConfig = toml::from_str(&format!(
        "rpc_url = \"http://rpc.betanet.thru.org:{}\"\n\
         [[wallets]]\nlabel = \"Fixture\"\naddress = \"{}\"\n",
        server.address().port(),
        crate::chains::thru::addresses::encode(&[0x11; 32]),
    ))
    .unwrap();
    let mut reader = Thru::new(config, Default::default()).unwrap();
    reader.http.client = reqwest::Client::builder()
        .no_proxy()
        .resolve("rpc.betanet.thru.org", *server.address())
        .build()
        .unwrap();
    reader
}

fn success() -> ResponseTemplate {
    let mut body = tests::frame(0, &[]);
    body.extend(tests::frame(0x80, b"grpc-status:0\r\n"));
    ResponseTemplate::new(200)
        .insert_header("content-type", "application/grpc-web+proto")
        .set_body_bytes(body)
}

async fn query(reader: &Thru, method: &str) {
    reader
        .query::<_, proto::Empty>(method, proto::Empty {})
        .await
        .unwrap();
}

#[tokio::test]
async fn independent_readers_and_clones_share_adaptive_provider_feedback() {
    let server = MockServer::builder().start().await;
    let starts = Arc::new(Mutex::new(Vec::<Instant>::new()));
    let observed = starts.clone();
    Mock::given(method("POST"))
        .respond_with(move |_: &Request| {
            let mut starts = observed.lock().unwrap();
            starts.push(Instant::now());
            if starts.len() == 1 {
                ResponseTemplate::new(429).insert_header("retry-after", "1")
            } else {
                success()
            }
        })
        .mount(&server)
        .await;
    let first = reader(&server);
    let second = reader(&server);
    tokio::join!(
        query(&first, "GetBlock"),
        query(&second, "BatchGetRawAccounts")
    );
    query(&first.clone(), "GetHeight").await;
    let starts = starts.lock().unwrap();
    assert_eq!(starts.len(), 4);
    assert!(starts[1].duration_since(starts[0]) >= Duration::from_secs(1));
    let stats = first.rpc_statistics();
    assert_eq!(stats, second.rpc_statistics());
    assert_eq!(stats["GetBlock"] + stats["BatchGetRawAccounts"], 3);
    assert_eq!(stats["GetHeight"], 1);
    assert_eq!(stats["rate_limit_responses"], 1);
}

#[tokio::test]
async fn http_and_grpc_retries_respect_the_shared_cooldown() {
    let server = MockServer::builder().start().await;
    let starts = Arc::new(Mutex::new(Vec::<Instant>::new()));
    let observed = starts.clone();
    Mock::given(method("POST"))
        .respond_with(move |_: &Request| {
            let mut starts = observed.lock().unwrap();
            starts.push(Instant::now());
            match starts.len() {
                1 => ResponseTemplate::new(503),
                2 => ResponseTemplate::new(200)
                    .insert_header("content-type", "application/grpc-web+proto")
                    .insert_header("retry-after", "2")
                    .insert_header("grpc-status", "8"),
                _ => success(),
            }
        })
        .mount(&server)
        .await;
    let reader = reader(&server);
    query(&reader, "GetBlock").await;
    let starts = starts.lock().unwrap();
    assert_eq!(starts.len(), 3);
    assert!(
        starts
            .windows(2)
            .all(|pair| pair[1].duration_since(pair[0]) >= Duration::from_secs(1))
    );
    assert!(starts[2].duration_since(starts[1]) >= Duration::from_secs(2));
    let stats = reader.rpc_statistics();
    assert_eq!(stats["GetBlock"], 3);
    assert_eq!(stats["rate_limit_responses"], 2);
    assert_eq!(stats["rate_limit_backoff_ms"], 3000);
    assert!(!stats.contains_key("transient_failures"));
}
