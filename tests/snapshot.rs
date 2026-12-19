use crypto_portfolio_tui::{
    chains::solana::Solana,
    config::{Config, TokenFilter},
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};

fn adapter(url: &str) -> Solana {
    let config:Config=toml::from_str(&format!("[[wallets]]\nlabel='Test'\naddress='5se1abTc4C38YWmekwVAL5uo9eprxNAjfgwcejvungZs'\nchains = [\"solana\"]\n\n[chains.solana]\nrpc_url={url:?}\nrefresh_every_slots=20\n")).unwrap();
    Solana::new(
        config.chains["solana"].as_solana().unwrap().clone(),
        TokenFilter::default(),
    )
    .unwrap()
}
fn keys(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| {
            let mut bytes = [0u8; 32];
            bytes[..8].copy_from_slice(&(i as u64).to_le_bytes());
            bs58::encode(bytes).into_string()
        })
        .collect()
}
fn part(request: &Value, slot: u64, attempt: usize) -> Value {
    let keys = request["params"][0].as_array().unwrap();
    assert!(keys.len() <= 100);
    json!({"jsonrpc":"2.0","id":request["id"],"result":{"context":{"slot":slot},"value":keys.iter().map(|key|json!({"key":key,"attempt":attempt,"observed_slot":slot})).collect::<Vec<_>>()}})
}

#[tokio::test]
async fn different_array_slots_complete_once_in_request_order_without_a_shared_cursor() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            let entries: Vec<Value> = request.body_json().unwrap();
            assert_eq!(entries.len(), 3);
            let replies = entries
                .iter()
                .enumerate()
                .rev()
                .map(|(i, entry)| part(entry, 200 + i as u64, 0))
                .collect::<Vec<_>>();
            ResponseTemplate::new(200).set_body_json(json!(replies))
        })
        .expect(1)
        .mount(&server)
        .await;
    let keys = keys(255);
    let scope = crypto_portfolio_tui::scheduling::collection::Collection::new(
        crypto_portfolio_tui::config::CollectionConfig {
            maximum_retries: 1,
            ..Default::default()
        },
        None,
    );
    let result = scope
        .run(adapter(&server.uri()).account_snapshot(&keys, 100), None)
        .await
        .unwrap()
        .unwrap();
    assert!(result["context"]["slot"].is_null());
    assert_eq!(result["context"]["slotRange"], json!({"min":200,"max":202}));
    assert_eq!(scope.progress().retry_attempts, 0);
    for (key, value) in keys.iter().zip(result["value"].as_array().unwrap()) {
        assert_eq!(value["key"], *key);
    }
}

#[tokio::test]
async fn a_951_account_inventory_keeps_every_drifting_chunk_without_alignment_reads() {
    let server = MockServer::start().await;
    let arrays = Arc::new(AtomicUsize::new(0));
    let singles = Arc::new(AtomicUsize::new(0));
    let (a, s) = (arrays.clone(), singles.clone());
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            if body.is_array() {
                a.fetch_add(1, Ordering::SeqCst);
                return ResponseTemplate::new(400);
            }
            let call = s.fetch_add(1, Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(part(&body, 200 + call as u64, 0))
        })
        .expect(21)
        .mount(&server)
        .await;
    let reader = adapter(&server.uri());
    let keys = keys(951);
    for round in 0..2 {
        let result = reader.account_snapshot(&keys, 100).await.unwrap();
        assert!(result["context"]["slot"].is_null());
        assert_eq!(
            result["context"]["slotRange"],
            json!({"min":200+round*10,"max":209+round*10})
        );
        for (key, value) in keys.iter().zip(result["value"].as_array().unwrap()) {
            assert_eq!(value["key"], *key);
        }
    }
    assert_eq!(arrays.load(Ordering::SeqCst), 1);
    assert_eq!(singles.load(Ordering::SeqCst), 20);
}

#[tokio::test]
async fn equal_array_slots_still_report_the_observed_common_slot() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            let body: Vec<Value> = request.body_json().unwrap();
            ResponseTemplate::new(200).set_body_json(
                body.iter()
                    .map(|entry| part(entry, 200, 0))
                    .collect::<Vec<_>>(),
            )
        })
        .expect(1)
        .mount(&server)
        .await;
    let result = adapter(&server.uri())
        .account_snapshot(&keys(255), 100)
        .await
        .unwrap();
    assert_eq!(result["context"]["slot"], 200);
    assert_eq!(result["context"]["slotRange"], json!({"min":200,"max":200}));
}

#[tokio::test]
async fn only_rejected_chunks_are_reread_and_completed_chunks_are_kept() {
    for error_code in [-32016, 429] {
        let server = MockServer::start().await;
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                let body: Vec<Value> = request.body_json().unwrap();
                let call = observed.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    assert_eq!(body.len(), 3);
                    let mut replies = body
                        .iter()
                        .enumerate()
                        .map(|(i, entry)| part(entry, 200 + i as u64, 0))
                        .collect::<Vec<_>>();
                    replies[1] = json!({"id":2,"error":{"code":error_code}});
                    ResponseTemplate::new(200).set_body_json(replies)
                } else {
                    assert_eq!(body.len(), 1);
                    assert_eq!(body[0]["params"][0], json!(keys(255)[100..200]));
                    assert_eq!(body[0]["params"][1]["minContextSlot"], 100);
                    ResponseTemplate::new(200).set_body_json(vec![part(&body[0], 205, 1)])
                }
            })
            .expect(2)
            .mount(&server)
            .await;
        let result = adapter(&server.uri())
            .account_snapshot(&keys(255), 100)
            .await
            .unwrap();
        assert_eq!(result["context"]["slotRange"], json!({"min":200,"max":205}));
        assert_eq!(result["value"][0]["attempt"], 0);
        assert_eq!(result["value"][100]["attempt"], 1);
        assert_eq!(result["value"][200]["attempt"], 0);
    }
}
#[tokio::test]
async fn persistent_minimum_context_errors_fail_without_publishing_missing_accounts() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            let body: Vec<Value> = request.body_json().unwrap();
            ResponseTemplate::new(200).set_body_json(
                body.iter()
                    .map(|entry| json!({"id":entry["id"],"error":{"code":-32016}}))
                    .collect::<Vec<_>>(),
            )
        })
        .expect(4)
        .mount(&server)
        .await;
    let error = adapter(&server.uri())
        .account_snapshot(&keys(255), 100)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("no incomplete snapshot was published")
    );
}

#[tokio::test]
async fn missing_duplicate_unknown_ids_regressed_slots_and_short_chunks_are_rejected() {
    for case in 0..9 {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                let body: Vec<Value> = request.body_json().unwrap();
                let mut replies = body
                    .iter()
                    .map(|entry| part(entry, 200, 0))
                    .collect::<Vec<_>>();
                match case {
                    0 => {
                        replies.pop();
                    }
                    1 => replies[1]["id"] = json!(1),
                    2 => replies[1]["id"] = json!(99),
                    3 => replies[1]["id"] = Value::Null,
                    4 => replies[1]["result"]["context"]["slot"] = json!(99),
                    5 => replies[1]["result"]["value"]
                        .as_array_mut()
                        .unwrap()
                        .pop()
                        .map(|_| ())
                        .unwrap(),
                    6 => replies[1] = json!({"id":2,"error":{"code":-32602}}),
                    7 => replies[1]["result"] = Value::Null,
                    _ => return ResponseTemplate::new(200).set_body_json(json!({"unexpected":[]})),
                }
                ResponseTemplate::new(200).set_body_json(replies)
            })
            .expect(1)
            .mount(&server)
            .await;
        assert!(
            adapter(&server.uri())
                .account_snapshot(&keys(255), 100)
                .await
                .is_err(),
            "case {case}"
        );
    }
}

#[tokio::test]
async fn explicit_array_rejections_are_cached_without_repeating_valid_individual_reads() {
    for status in [400, 405, 413] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                let body: Value = request.body_json().unwrap();
                if body.is_array() {
                    return ResponseTemplate::new(status);
                }
                ResponseTemplate::new(200).set_body_json(part(&body, 200, 0))
            })
            .expect(7)
            .mount(&server)
            .await;
        let reader = adapter(&server.uri());
        for _ in 0..2 {
            assert_eq!(
                reader.account_snapshot(&keys(255), 100).await.unwrap()["context"]["slot"],
                200
            );
        }
    }
    for code in [-32600, -32601] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                let body: Value = request.body_json().unwrap();
                if body.is_array() {
                    return ResponseTemplate::new(200)
                        .set_body_json(json!({"error":{"code":code}}));
                }
                ResponseTemplate::new(200).set_body_json(part(&body, 200, 0))
            })
            .expect(7)
            .mount(&server)
            .await;
        let reader = adapter(&server.uri());
        for _ in 0..2 {
            reader.account_snapshot(&keys(255), 100).await.unwrap();
        }
    }
}

#[tokio::test]
async fn first_batch_throttle_selects_individual_calls_for_the_session_after_success() {
    let array_errors = (1..=3)
        .map(|id| json!({"id":id,"error":{"code":429}}))
        .collect::<Vec<_>>();
    for (throttle, wait_seconds) in [
        (
            ResponseTemplate::new(429).insert_header("Retry-After", "2"),
            2,
        ),
        (
            ResponseTemplate::new(200).set_body_json(json!({"error":{"code":429}})),
            1,
        ),
        (ResponseTemplate::new(200).set_body_json(array_errors), 1),
    ] {
        let cooldown = Duration::from_secs(wait_seconds);
        let server = MockServer::start().await;
        let arrays = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new([
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
        ]);
        let throttle_at = Mutex::new(None::<Instant>);
        let (observed_arrays, observed_calls) = (arrays.clone(), calls.clone());
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                let body: Value = request.body_json().unwrap();
                if body.is_array() {
                    observed_arrays.fetch_add(1, Ordering::SeqCst);
                    *throttle_at.lock().unwrap() = Some(Instant::now());
                    return throttle.clone();
                }
                assert!(throttle_at.lock().unwrap().unwrap().elapsed() >= cooldown);
                let id = body["id"].as_u64().unwrap() as usize;
                let call = observed_calls[id - 1].fetch_add(1, Ordering::SeqCst);
                if id == 2 && call == 0 {
                    return ResponseTemplate::new(429).insert_header("Retry-After", "1");
                }
                ResponseTemplate::new(200).set_body_json(part(&body, 200 + id as u64, 0))
            })
            .expect(8)
            .mount(&server)
            .await;
        let reader = adapter(&server.uri());
        let keys = keys(255);
        let result = reader.account_snapshot(&keys, 100).await.unwrap();
        assert_eq!(result["context"]["slotRange"], json!({"min":201,"max":203}));
        assert_eq!(arrays.load(Ordering::SeqCst), 1);
        assert_eq!(
            calls.each_ref().map(|count| count.load(Ordering::SeqCst)),
            [1, 2, 1]
        );

        let result = reader.account_snapshot(&keys, 100).await.unwrap();
        assert_eq!(result["context"]["slotRange"], json!({"min":201,"max":203}));
        assert_eq!(arrays.load(Ordering::SeqCst), 1);
        assert_eq!(
            calls.each_ref().map(|count| count.load(Ordering::SeqCst)),
            [2, 3, 2]
        );
    }
}

#[tokio::test]
async fn failed_individual_fallback_leaves_batching_available() {
    let server = MockServer::start().await;
    let arrays = AtomicUsize::new(0);
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let Some(entries) = body.as_array() else {
                return ResponseTemplate::new(403);
            };
            if arrays.fetch_add(1, Ordering::SeqCst) == 0 {
                return ResponseTemplate::new(429).insert_header("Retry-After", "1");
            }
            ResponseTemplate::new(200).set_body_json(
                entries
                    .iter()
                    .map(|entry| part(entry, 220, 0))
                    .collect::<Vec<_>>(),
            )
        })
        .mount(&server)
        .await;
    let reader = adapter(&server.uri());
    let keys = keys(255);
    let error = reader.account_snapshot(&keys, 100).await.unwrap_err();
    assert!(format!("{error:#}").contains("HTTP 403"));
    let result = reader.account_snapshot(&keys, 100).await.unwrap();
    assert_eq!(result["context"]["slot"], 220);
    assert_eq!(reader.rpc_statistics().get("snapshot_batch"), Some(&2));
}

#[tokio::test]
async fn empty_duplicate_inputs_and_permanent_upstream_failures_remain_errors() {
    let server = MockServer::start().await;
    let reader = adapter(&server.uri());
    assert!(reader.account_snapshot(&[], 100).await.is_err());
    assert!(
        reader
            .account_snapshot(&[keys(1)[0].clone(), keys(1)[0].clone()], 100)
            .await
            .is_err()
    );
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(403))
        .expect(1)
        .mount(&server)
        .await;
    assert!(reader.account_snapshot(&keys(255), 100).await.is_err());
}

#[tokio::test]
async fn single_chunk_keeps_its_actual_slot_and_rejects_regressed_or_short_replies() {
    for case in 0..3 {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                let body: Value = request.body_json().unwrap();
                assert!(body.is_object());
                let mut reply = part(&body, if case == 1 { 99 } else { 200 }, 0);
                if case == 2 {
                    reply["result"]["value"].as_array_mut().unwrap().pop();
                }
                ResponseTemplate::new(200).set_body_json(reply)
            })
            .expect(1)
            .mount(&server)
            .await;
        let result = adapter(&server.uri())
            .account_snapshot(&keys(42), 100)
            .await;
        if case == 0 {
            assert_eq!(result.unwrap()["context"]["slot"], 200);
        } else {
            assert!(result.is_err());
        }
    }
}
