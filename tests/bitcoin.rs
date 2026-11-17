use bitcoin::{Address, CompressedPublicKey, Network, secp256k1::Secp256k1};
use crypto_portfolio_tui::{
    chains::bitcoin::Bitcoin,
    config::{
        BitcoinConfig, ChainSettings, Config, TokenFilter,
        bitcoin::{NATIVE_BTC, canonical_address},
    },
    model::Portfolio,
    tracker::{self, ChainAdapter},
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

const OWNER: &str = "178erMJjbvvgxuYvQaEVWgSXe7YuLiw1i4";
const SECOND: &str = "3J98t1WpEZ73CNmQviecrnyiWrnqRhWNLy";
const GENESIS: &str = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f";

fn config(base: &str, owners: &[&str]) -> Config {
    let wallets = owners
        .iter()
        .enumerate()
        .map(|(i, address)| {
            format!("[[wallets]]\nlabel='Wallet {i}'\naddress='{address}'\nchains=['bitcoin']\n")
        })
        .collect::<String>();
    toml::from_str(&format!("{wallets}\n[chains.bitcoin]\napi_url='{base}/api'\n[chains.bitcoin.prices]\napi_url='{base}'")).unwrap()
}
fn settings(config: &Config) -> BitcoinConfig {
    let ChainSettings::Bitcoin(settings) = &config.chains["bitcoin"] else {
        panic!()
    };
    settings.clone()
}
fn adapter(config: &Config) -> Bitcoin {
    Bitcoin::new(settings(config), config.tokens.clone()).unwrap()
}
fn stats(funded: u64, spent: u64) -> Value {
    json!({"tx_count":if funded>0||spent>0{2}else{0},"funded_txo_count":u64::from(funded>0),"spent_txo_count":u64::from(spent>0),"funded_txo_sum":funded,"spent_txo_sum":spent})
}
fn summary(owner: &str, confirmed: u64, pending: i64) -> Value {
    json!({"address":owner,"chain_stats":stats(confirmed,0),"mempool_stats":stats(pending.max(0) as u64,pending.unsigned_abs()*u64::from(pending<0))})
}
async fn network(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path(format!("/api/block/{GENESIS}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":GENESIS,"height":0})))
        .expect(1)
        .mount(server)
        .await;
}
async fn price(server: &MockServer, body: Value) {
    Mock::given(method("GET"))
        .and(path("/prices/current/coingecko:bitcoin"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}
fn quote() -> Value {
    json!({"coins":{"coingecko:bitcoin":{"price":"50000.25","timestamp":Timestamp::now().as_second(),"confidence":"0.99"}}})
}
async fn address(server: &MockServer, owner: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/api/address/{owner}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}
fn witness_addresses(network: Network) -> [String; 2] {
    let key = CompressedPublicKey::from_str(
        "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
    )
    .unwrap();
    [
        Address::p2wpkh(&key, network).to_string(),
        Address::p2tr(
            &Secp256k1::verification_only(),
            key.0.x_only_public_key().0,
            None,
            network,
        )
        .to_string(),
    ]
}

#[test]
fn mainnet_address_checks_cover_legacy_segwit_taproot_case_and_checksums() {
    let witness = witness_addresses(Network::Bitcoin);
    for address in [OWNER, SECOND, witness[0].as_str(), witness[1].as_str()] {
        assert!(canonical_address(address).is_ok());
    }
    assert_eq!(
        canonical_address(&witness[0].to_uppercase()).unwrap(),
        witness[0]
    );
    for address in [
        "1wizSAYSbuyXbt9d8JV8ytm5acqq2TorD",
        "xpub-invalid",
        "0x0000000000000000000000000000000000000000",
        "not-an-address",
    ] {
        assert!(canonical_address(address).is_err());
    }
    for address in witness_addresses(Network::Testnet) {
        assert!(canonical_address(&address).is_err());
    }
    assert!(canonical_address(&format!("bC{}", &witness[0][2..])).is_err());
    let mut cfg = config(
        "http://localhost",
        &[&witness[0], &witness[0].to_uppercase()],
    );
    assert!(cfg.validate().is_err());
    cfg = config("http://localhost", &[OWNER, OWNER]);
    assert!(cfg.validate().is_err());
}

#[test]
fn settings_defaults_validation_filters_and_registry_are_offline() {
    let cfg: Config = toml::from_str(&format!(
        "[[wallets]]\nlabel='BTC'\naddress='{OWNER}'\nchains=['bitcoin']"
    ))
    .unwrap();
    cfg.validate().unwrap();
    let s = settings(&cfg);
    assert_eq!(s.api_url, "https://blockstream.info/api");
    assert_eq!(s.refresh_every_seconds, 60);
    let runtimes = tracker::adapters(&cfg).unwrap();
    assert_eq!(runtimes[0].refresh_every, 60);
    assert_eq!(runtimes[0].adapter.wallet_addresses(), [OWNER]);
    for (field, value) in [
        ("refresh_every_seconds", 0),
        ("poll_interval_ms", 10),
        ("max_in_flight", 0),
    ] {
        let text = format!(
            "[[wallets]]\nlabel='BTC'\naddress='{OWNER}'\nchains=['bitcoin']\n[chains.bitcoin]\n{field}={value}"
        );
        let bad: Config = toml::from_str(&text).unwrap();
        assert!(bad.validate().is_err());
    }
    let mut bad = settings(&cfg);
    bad.api_url = "file:///tmp/no".into();
    assert!(bad.validate().is_err());
    let mut bad = settings(&cfg);
    bad.prices.min_confidence = Decimal::ZERO;
    assert!(bad.validate().is_err());
    let mut bad = settings(&cfg);
    bad.prices.max_price_age_seconds = 0;
    assert!(bad.validate().is_err());
    let mut cfg = cfg;
    cfg.tokens.ignore = vec![NATIVE_BTC.into()];
    cfg.validate().unwrap();
}

#[tokio::test]
async fn projected_balances_are_exact_wallet_holdings_and_self_transfers_are_not_double_counted() {
    let server = MockServer::start().await;
    network(&server).await;
    price(&server, quote()).await;
    address(&server, OWNER, summary(OWNER, 100_000_000, -25_000_000)).await;
    address(&server, SECOND, summary(SECOND, 0, 24_000_000)).await;
    let reader = adapter(&config(&server.uri(), &[OWNER, SECOND]));
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("bitcoin", reader.read_sources(7).await),
        "{:?}",
        portfolio.errors
    );
    let sources: Vec<_> = portfolio.sources.values().collect();
    assert_eq!(sources.len(), 2);
    assert!(
        sources
            .iter()
            .all(|source| source.state_cursor.is_none() && source.is_wallet())
    );
    let total: Decimal = sources
        .iter()
        .flat_map(|source| &source.positions)
        .map(|p| p.amount.unwrap())
        .sum();
    assert_eq!(total, Decimal::new(99, 2));
    assert_eq!(portfolio.total(), Decimal::from_str("49500.2475").unwrap());
    assert!(
        sources
            .iter()
            .flat_map(|s| &s.positions)
            .any(|p| p.details.contains("-0.25000000 BTC"))
    );
    assert_eq!(portfolio.chains["bitcoin"].snapshot_cursor, None);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 4);
    assert!(requests.iter().all(|r| r.method == "GET"));
    assert!(
        !requests
            .iter()
            .any(|r| r.url.path().contains("txs") || r.url.path().contains("utxo"))
    );
}

#[tokio::test]
async fn network_identity_is_cached_but_balances_and_pending_replacements_are_reread() {
    let server = MockServer::start().await;
    network(&server).await;
    price(&server, quote()).await;
    let pending = Arc::new(AtomicI64::new(-20_000_000));
    let state = pending.clone();
    Mock::given(path(format!("/api/address/{OWNER}")))
        .respond_with(move |_: &Request| {
            ResponseTemplate::new(200).set_body_json(summary(
                OWNER,
                100_000_000,
                state.load(Ordering::SeqCst),
            ))
        })
        .expect(3)
        .mount(&server)
        .await;
    let reader = adapter(&config(&server.uri(), &[OWNER]));
    let mut p = Portfolio::default();
    for (delta, expected) in [(-20_000_000, 80), (0, 100), (30_000_000, 130)] {
        pending.store(delta, Ordering::SeqCst);
        assert!(p.apply_batch("bitcoin", reader.read_sources(9).await));
        assert_eq!(
            p.sources.values().next().unwrap().positions[0].amount,
            Some(Decimal::new(expected, 2))
        );
    }
    assert!(reader.head().await.unwrap() > 1_000_000_000);
}

#[tokio::test]
async fn pending_incoming_outputs_spent_again_only_contribute_the_unspent_net() {
    let server = MockServer::start().await;
    network(&server).await;
    price(&server, quote()).await;
    let mut body = summary(OWNER, 0, 0);
    body["mempool_stats"] = stats(100_000_000, 80_000_000);
    address(&server, OWNER, body).await;
    let reader = adapter(&config(&server.uri(), &[OWNER]));
    let result = reader.read_sources(1).await;
    let source = result[0].1.as_ref().unwrap();
    assert_eq!(source.positions[0].amount, Some(Decimal::new(2, 1)));
}

#[tokio::test]
async fn any_invalid_wallet_response_retains_every_prior_wallet_and_timestamp() {
    let server = MockServer::start().await;
    network(&server).await;
    price(&server, quote()).await;
    address(&server, OWNER, summary(OWNER, 100_000_000, 0)).await;
    let fail = Arc::new(AtomicBool::new(false));
    let state = fail.clone();
    Mock::given(path(format!("/api/address/{SECOND}")))
        .respond_with(move |_: &Request| {
            if state.load(Ordering::SeqCst) {
                ResponseTemplate::new(403)
            } else {
                ResponseTemplate::new(200).set_body_json(summary(SECOND, 20_000_000, 0))
            }
        })
        .mount(&server)
        .await;
    let reader = adapter(&config(&server.uri(), &[OWNER, SECOND]));
    let mut p = Portfolio::default();
    assert!(p.apply_batch("bitcoin", reader.read_sources(1).await));
    let before = serde_json::to_value(&p.sources).unwrap();
    fail.store(true, Ordering::SeqCst);
    assert!(!p.apply_batch("bitcoin", reader.read_sources(2).await));
    assert_eq!(serde_json::to_value(&p.sources).unwrap(), before);
}

#[tokio::test]
async fn missing_mempool_wrong_owner_invalid_integers_and_impossible_balances_never_become_zero() {
    let mut missing = summary(OWNER, 0, 0);
    missing.as_object_mut().unwrap().remove("mempool_stats");
    let mut overspent = summary(OWNER, 1, 0);
    overspent["chain_stats"] = stats(1, 2);
    let mut float = summary(OWNER, 0, 0);
    float["chain_stats"]["funded_txo_sum"] = json!(1.5);
    let mut bad_counts = summary(OWNER, 10, 0);
    bad_counts["chain_stats"]["spent_txo_count"] = json!(2);
    let mut bad_tx = summary(OWNER, 10, 0);
    bad_tx["chain_stats"]["tx_count"] = json!(0);
    for body in [
        missing,
        overspent,
        float,
        bad_counts,
        bad_tx,
        summary(SECOND, 1, 0),
        summary(OWNER, 1, -2),
        summary(OWNER, 2_100_000_000_000_001, 0),
        json!({}),
    ] {
        let server = MockServer::start().await;
        network(&server).await;
        price(&server, quote()).await;
        address(&server, OWNER, body).await;
        let reader = adapter(&config(&server.uri(), &[OWNER]));
        assert!(reader.read_sources(1).await[0].1.is_err());
    }
}

#[tokio::test]
async fn genuine_zero_balances_succeed_even_when_price_data_is_missing() {
    let server = MockServer::start().await;
    network(&server).await;
    price(&server, json!({"coins":{}})).await;
    address(&server, OWNER, summary(OWNER, 0, 0)).await;
    let reader = adapter(&config(&server.uri(), &[OWNER]));
    let mut p = Portfolio::default();
    assert!(p.apply_batch("bitcoin", reader.read_sources(1).await));
    assert!(!p.incomplete());
    assert!(p.sources.values().next().unwrap().positions.is_empty());
}

#[tokio::test]
async fn spending_all_confirmed_btc_keeps_pending_details_and_a_known_zero_without_a_quote() {
    let server = MockServer::start().await;
    network(&server).await;
    price(&server, json!({"coins":{}})).await;
    address(&server, OWNER, summary(OWNER, 100_000_000, -100_000_000)).await;
    let reader = adapter(&config(&server.uri(), &[OWNER]));
    let mut p = Portfolio::default();
    assert!(p.apply_batch("bitcoin", reader.read_sources(1).await));
    assert!(!p.incomplete());
    let position = &p.sources.values().next().unwrap().positions[0];
    assert_eq!(position.amount, Some(Decimal::ZERO));
    assert_eq!(position.net_usd, Some(Decimal::ZERO));
    assert!(position.details.contains("-1.00000000 BTC"));
}

#[tokio::test]
async fn missing_stale_or_invalid_quotes_keep_btc_visible_and_unpriced() {
    let mut stale = quote();
    stale["coins"]["coingecko:bitcoin"]["timestamp"] = json!(Timestamp::now().as_second() - 2000);
    let mut low = quote();
    low["coins"]["coingecko:bitcoin"]["confidence"] = json!("0.1");
    let mut wrong_decimals = quote();
    wrong_decimals["coins"]["coingecko:bitcoin"]["decimals"] = json!(18);
    for body in [json!({"coins":{}}), stale, low, wrong_decimals] {
        let server = MockServer::start().await;
        network(&server).await;
        price(&server, body).await;
        address(&server, OWNER, summary(OWNER, 100_000_000, 0)).await;
        let reader = adapter(&config(&server.uri(), &[OWNER]));
        let mut p = Portfolio::default();
        assert!(p.apply_batch("bitcoin", reader.read_sources(1).await));
        assert_eq!(p.unpriced(), 1);
        assert!(p.incomplete());
        let position = &p.sources.values().next().unwrap().positions[0];
        assert_eq!(position.amount, Some(Decimal::ONE));
        assert_eq!(position.net_usd, None);
    }
}

#[tokio::test]
async fn wallet_scope_is_applied_before_requests_and_native_ignore_include_rules_are_preserved() {
    let server = MockServer::start().await;
    network(&server).await;
    price(&server, quote()).await;
    address(&server, SECOND, summary(SECOND, 100_000_000, 0)).await;
    let mut cfg = config(&server.uri(), &[OWNER, SECOND]);
    cfg.tokens.ignore = vec![NATIVE_BTC.into()];
    let all = adapter(&cfg);
    assert!(all.for_wallet("invalid").is_none());
    let selected = all.for_wallet(SECOND).unwrap();
    let mut p = Portfolio::default();
    assert!(p.apply_scoped_batch("bitcoin", Some(SECOND), selected.read_sources(1).await));
    assert_eq!(p.total(), Decimal::ZERO);
    assert!(p.sources.values().next().unwrap().positions[0].ignored);
    assert!(
        !server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|r| r.url.path() == format!("/api/address/{OWNER}"))
    );
}

#[tokio::test]
async fn include_is_a_display_override_and_does_not_hide_other_assets() {
    let server = MockServer::start().await;
    network(&server).await;
    price(&server, quote()).await;
    address(&server, SECOND, summary(SECOND, 100_000_000, 0)).await;
    let cfg = config(&server.uri(), &[SECOND]);
    let reader = Bitcoin::new(
        settings(&cfg),
        TokenFilter {
            include: vec!["lighter:3".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let result = reader.read_sources(2).await;
    assert_eq!(
        result[0].1.as_ref().unwrap().positions[0].amount,
        Some(Decimal::ONE)
    );
}

#[tokio::test]
async fn high_turnover_cumulative_sums_are_not_mistaken_for_current_supply() {
    let server = MockServer::start().await;
    network(&server).await;
    price(&server, quote()).await;
    let mut body = summary(OWNER, 1, 0);
    body["chain_stats"] = stats(u64::MAX, u64::MAX - 100_000_000);
    address(&server, OWNER, body).await;
    let reader = adapter(&config(&server.uri(), &[OWNER]));
    let result = reader.read_sources(1).await;
    assert_eq!(
        result[0].1.as_ref().unwrap().positions[0].amount,
        Some(Decimal::ONE)
    );
}

#[tokio::test]
async fn wrong_network_identity_fails_before_any_address_or_price_request() {
    let server = MockServer::start().await;
    Mock::given(path(format!("/api/block/{GENESIS}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"wrong","height":0})))
        .expect(1)
        .mount(&server)
        .await;
    let reader = adapter(&config(&server.uri(), &[OWNER]));
    assert!(reader.read_sources(1).await[0].1.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn provider_overload_retries_through_shared_transport_before_publishing() {
    let server = MockServer::start().await;
    network(&server).await;
    price(&server, quote()).await;
    Mock::given(path(format!("/api/address/{OWNER}")))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .expect(1)
        .with_priority(1)
        .mount(&server)
        .await;
    address(&server, OWNER, summary(OWNER, 1, 0)).await;
    let reader = adapter(&config(&server.uri(), &[OWNER]));
    let mut p = Portfolio::default();
    assert!(p.apply_batch("bitcoin", reader.read_sources(1).await));
    assert_eq!(
        p.sources.values().next().unwrap().positions[0].amount,
        Some(Decimal::new(1, 8))
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}
