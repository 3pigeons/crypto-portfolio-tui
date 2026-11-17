use crypto_portfolio_tui::{
    chains::solana::{SOL_MINT, Solana, TOKEN_PROGRAM, jupiter::Jupiter},
    config::{ChainConfig, JupiterConfig, TokenFilter, Wallet},
    tracker::ChainAdapter,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{body_partial_json, method, path, query_param},
};

fn mint(byte: u8) -> String {
    bs58::encode([byte; 32]).into_string()
}
fn settings() -> JupiterConfig {
    JupiterConfig {
        api_key_env: "PORTFOLIO_TEST_JUPITER_KEY_UNSET".into(),
        nav_fallback: false,
        ..Default::default()
    }
}
fn registry() -> Value {
    json!([
        {"id":SOL_MINT,"symbol":"SOL","isVerified":true,"usdPrice":999999},
        {"id":mint(1),"symbol":"TestUSD","isVerified":true},
        {"id":mint(2),"symbol":"Spam","isVerified":true,"audit":{"isSus":true}}
    ])
}

#[tokio::test]
async fn startup_registry_is_shared_across_clones_and_reloaded_only_for_a_new_session() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tokens/v2/tag"))
        .and(query_param("query", "verified"))
        .respond_with(ResponseTemplate::new(200).set_body_json(registry()))
        .expect(2)
        .mount(&server)
        .await;
    let mut client = Jupiter::new(&settings()).unwrap();
    client.api_url = server.uri();
    let cloned = client.clone();
    let (first, second) = tokio::join!(client.registry(), cloned.registry());
    assert!(Arc::ptr_eq(
        first.as_ref().unwrap(),
        second.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(
        first.as_ref().unwrap(),
        client.registry().await.as_ref().unwrap()
    ));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    let mut restarted = Jupiter::new(&settings()).unwrap();
    restarted.api_url = server.uri();
    assert!(restarted.registry().await.is_ok());
}

#[tokio::test]
async fn failed_startup_registry_is_reported_and_not_retried_on_later_refreshes() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tokens/v2/tag"))
        .respond_with(ResponseTemplate::new(400))
        .expect(1)
        .mount(&server)
        .await;
    let mut client = Jupiter::new(&settings()).unwrap();
    client.api_url = server.uri();
    assert!(
        client
            .registry()
            .await
            .as_ref()
            .unwrap_err()
            .contains("restart to retry")
    );
    assert!(client.clone().registry().await.is_err());
    assert!(client.registry().await.is_err());
}

#[tokio::test]
async fn registry_loads_once_but_prices_refresh_and_spam_is_never_requested() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tokens/v2/tag"))
        .respond_with(ResponseTemplate::new(200).set_body_json(registry()))
        .expect(1)
        .mount(&server)
        .await;
    let ids = BTreeSet::from([SOL_MINT.to_owned(), mint(1)])
        .into_iter()
        .collect::<Vec<_>>()
        .join(",");
    let count = Arc::new(AtomicU64::new(0));
    let calls = count.clone();
    Mock::given(method("GET")).and(path("/price/v3")).and(query_param("ids", ids))
        .respond_with(move |_: &Request| {
            let price = if calls.fetch_add(1, Ordering::SeqCst) == 0 { 100 } else { 200 };
            ResponseTemplate::new(200).set_body_json(json!({SOL_MINT:{"usdPrice":price,"blockId":2_999_990},mint(1):{"usdPrice":1,"blockId":2_999_990}}))
        }).expect(2).mount(&server).await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method":"getSlot"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"result":3_000_000})))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"method":"getTokenAccountsByOwner"}),
        ))
        .respond_with(|request: &Request| {
            let body: Value = request.body_json().unwrap();
            assert_eq!(body["params"][2]["encoding"], "base64");
            let owner_b = body["params"][0] == mint(43);
            let base = if owner_b { 110 } else { 100 };
            let rows: Vec<_> = if body["params"][1]["programId"] == TOKEN_PROGRAM {
                (0..3).map(|i| json!({"pubkey":mint(base+i)})).collect()
            } else {
                vec![]
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"result":{"context":{"slot":2_999_999},"value":rows}}))
        })
        .expect(8)
        .mount(&server)
        .await;
    Mock::given(method("POST")).and(body_partial_json(json!({"method":"getMultipleAccounts"})))
        .respond_with(|request: &Request| {
            let body: Value = request.body_json().unwrap();
            assert_eq!(body["params"][1]["minContextSlot"],2_999_999);
            let keys = body["params"][0].as_array().unwrap();
            assert_eq!(keys.len(),8); // Both native wallet accounts and all six discovered accounts.
            let accounts: Vec<_> = keys.iter().map(|key| {
                if key == &mint(42) || key == &mint(43) { return json!({"lamports":1_000_000_000,"owner":"11111111111111111111111111111111"}); }
                let (base,owner) = if (0..3).any(|i| key == &mint(100+i)) { (100,mint(42)) } else { (110,mint(43)) };
                let i = (0..3).find(|i| key == &mint(base+i)).unwrap();
                let mut account = account(&mint(i+1),if i == 0 { "1000" } else { "1000000000" })["account"].clone();
                account["owner"] = json!(TOKEN_PROGRAM);
                account["data"]["parsed"]["info"]["owner"] = json!(owner);
                account
            }).collect();
            ResponseTemplate::new(200).set_body_json(json!({"result":{"context":{"slot":3_000_000},"value":accounts}}))
        }).expect(2).mount(&server).await;
    let config = ChainConfig {
        rpc_url: server.uri(),
        rpc_url_env: None,
        rpc: Default::default(),
        refresh_every_slots: 20,
        poll_interval_ms: 1000,
        commitment: "confirmed".into(),
        kamino: false,
        native_stake: false,
        jup_staking: false,
        lending: crypto_portfolio_tui::config::LendingConfig {
            juplend: false,
            project0: false,
            save: false,
        },
        liquidity: crypto_portfolio_tui::config::LiquidityConfig {
            enabled: false,
            ..Default::default()
        },
        jupiter: settings(),
        wallets: vec![
            Wallet {
                label: "A".into(),
                address: mint(42),
            },
            Wallet {
                label: "B".into(),
                address: mint(43),
            },
        ],
    };
    let mut adapter = Solana::new(config, TokenFilter::default()).unwrap();
    adapter.jupiter.api_url = server.uri();
    // Discovery slots may differ; every balance must use the one getMultipleAccounts context.
    let first = adapter.read_sources(500).await;
    let second = adapter.read_sources(520).await;
    for (results, price) in [(&first, 100), (&second, 200)] {
        assert_eq!(results.len(), 2);
        for (_, result) in results {
            let source = result.as_ref().unwrap();
            assert_eq!(source.state_cursor, Some(3_000_000));
            assert!(source.notices.is_empty(), "{:?}", source.notices);
            assert_eq!(
                source
                    .positions
                    .iter()
                    .find(|p| p.mint.as_deref() == Some(SOL_MINT))
                    .unwrap()
                    .net_usd,
                Some(Decimal::from(price))
            );
            assert!(
                source
                    .positions
                    .iter()
                    .filter(|p| p.mint.as_deref() == Some(&mint(2))
                        || p.mint.as_deref() == Some(&mint(3)))
                    .all(|p| !p.accepted() && p.net_usd.is_none())
            );
            assert!(source.freshness.contains("loaded at startup"));
        }
    }
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

fn account(mint: &str, raw: &str) -> Value {
    json!({"account":{"data":{"parsed":{"info":{"mint":mint,"tokenAmount":{"amount":raw,"decimals":2}}}}}})
}

#[tokio::test]
async fn price_requests_split_at_fifty_and_missing_prices_stay_missing() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/price/v3"))
        .respond_with(|request: &Request| {
            let ids = request
                .url
                .query_pairs()
                .find(|(key, _)| key == "ids")
                .unwrap()
                .1
                .to_string();
            let ids: Vec<_> = ids.split(',').collect();
            assert!(ids.len() <= 50);
            // Return one fewer mint per batch: omissions must never become zero quotes.
            let prices: serde_json::Map<String, Value> = ids
                .iter()
                .skip(1)
                .map(|id| ((*id).into(), json!({"usdPrice":1,"blockId":1000})))
                .collect();
            ResponseTemplate::new(200).set_body_json(prices)
        })
        .expect(2)
        .mount(&server)
        .await;
    let mut client = Jupiter::new(&settings()).unwrap();
    client.api_url = server.uri();
    let mints = (1..=51).map(mint).collect();
    assert_eq!(client.prices(&mints).await.unwrap().len(), 49);
}
