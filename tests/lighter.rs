use crypto_portfolio_tui::{
    chains::lighter::Lighter,
    config::{ChainSettings, Config},
    model::{Portfolio, TokenTrust},
    snapshots::SavedSnapshot,
    tracker::{self, ChainAdapter},
    ui::{self, View},
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

#[path = "lighter/staking.rs"]
mod staking;

const WALLET: &str = "0x00000000000000000000000000000000000000aa";
fn number(s: &str) -> Decimal {
    s.parse().unwrap()
}
fn config(url: &str) -> Config {
    toml::from_str(&format!(
        r#"[[wallets]]
label="Sample"
address="{WALLET}"
chains = ["lighter"]


[chains.lighter]
api_url = "{url}"
"#
    ))
    .unwrap()
}
fn adapter(config: &Config) -> Lighter {
    let ChainSettings::Lighter(c) = &config.chains["lighter"] else {
        panic!()
    };
    Lighter::new(c.clone(), config.tokens.clone()).unwrap()
}
fn perp(market: u64, sign: i8, mode: u8, pnl: &str) -> Value {
    json!({"market_id":market,"symbol":"ETH","sign":sign,"position":"1","avg_entry_price":"1990",
        "position_value":"2000","unrealized_pnl":pnl,"liquidation_price":"1000","margin_mode":mode,"allocated_margin":"20"})
}
fn account(index: u64) -> Value {
    let mut a = json!({"code":0,"index":index,"account_index":index,"account_type":0,
        "l1_address":WALLET,"account_trading_mode":0,"collateral":"100","available_balance":"50",
        "total_asset_value":"110","transaction_time":1,
        "positions":[perp(0,1,0,"10")],
        "assets":[
            {"symbol":"USDC","asset_id":3,"balance":"10","locked_balance":"3","margin_balance":"100","margin_mode":"disabled"},
            {"symbol":"ETH","asset_id":1,"balance":"2","locked_balance":"0","margin_balance":"0","margin_mode":"disabled"}
        ],"shares":[{"public_pool_index":100,"shares_amount":10}],"pending_unlocks":[],"bo_positions":[]});
    if index == 11 {
        a["account_type"] = json!(1);
        a["account_trading_mode"] = json!(1);
        a["collateral"] = json!("50");
        a["total_asset_value"] = json!("45");
        a["positions"] = json!([perp(0, -1, 1, "-5")]);
        a["assets"] = json!([{"symbol":"USDC","asset_id":3,"balance":"5","locked_balance":"0","margin_balance":"50","margin_mode":"enabled"}]);
        a["shares"][0]["shares_amount"] = json!(5);
    }
    if index == 100 {
        a["account_type"] = json!(2);
        a["total_asset_value"] = json!("1000");
        a["shares"] = json!([]);
        a["pool_info"] = json!({"total_shares":100,"operator_fee":"10"});
    }
    a
}

#[derive(Default)]
struct State {
    mode: AtomicU8,
    high_price: AtomicBool,
    slow_prices: AtomicBool,
    calls: Mutex<BTreeMap<String, usize>>,
    starts: Mutex<BTreeMap<String, std::time::Instant>>,
}
struct Fixture {
    server: MockServer,
    state: Arc<State>,
}
impl Fixture {
    async fn new() -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(State::default());
        let observed = state.clone();
        Mock::given(method("GET")).respond_with(move |r: &Request| {
            assert!(!r.headers.contains_key("authorization"));
            let endpoint = r.url.path();
                let key = if r.url.query_pairs().any(|(k,v)| k == "by" && v == "index") { "pool" } else { endpoint };
                observed.starts.lock().unwrap().entry(key.into()).or_insert_with(std::time::Instant::now);
            *observed.calls.lock().unwrap().entry(endpoint.into()).or_default() += 1;
            let mode = observed.mode.load(Ordering::SeqCst);
            let mut response = if endpoint == "/api/v1/assetDetails" {
                json!({"code":200,"asset_details":[
                    {"asset_id":3,"symbol":"USDC","index_price":"1"},
                    {"asset_id":1,"symbol":if mode==5 {"WRONG"} else {"ETH"},"index_price": if mode==10 {Value::Null} else if observed.high_price.load(Ordering::SeqCst) {json!("3000")} else {json!("2000")}}
                ]})
            } else if endpoint == "/api/v1/account" {
                let query: BTreeMap<_,_> = r.url.query_pairs().map(|(a,b)| (a.into_owned(),b.into_owned())).collect();
                assert_eq!(query["active_only"], "true");
                if query["by"] == "index" {
                    assert_eq!(query["value"], "100");
                    let mut pool = account(100);
                    if mode==6 { pool["index"] = json!(101); pool["account_index"] = json!(101); }
                    if mode==7 { pool["pool_info"]["total_shares"] = json!(0); }
                    if mode==15 { return ResponseTemplate::new(400); }
                    json!({"code":200,"total":1,"accounts":[pool]})
                } else {
                    assert_eq!(query["by"], "l1_address");
                    assert_eq!(query["value"], WALLET);
                    if mode == 100 { return ResponseTemplate::new(200).set_body_json(json!({"code":200,"total":0,"accounts":[]})); }
                    if query.contains_key("cursor") {
                        assert_eq!(query["cursor"], "next");
                        let a = if mode==3 {account(10)} else {account(11)};
                        json!({"code":200,"total":if mode==16 {4} else {3},"accounts":[a,account(100)],"next_cursor":if mode==4 {json!("next")}else{Value::Null}})
                    } else {
                        let mut a = account(10);
                        match mode {
                            1 => a["l1_address"] = json!("0x00000000000000000000000000000000000000bb"),
                            11 => { a.as_object_mut().unwrap().remove("total_asset_value"); },
                            12 => a["assets"][0]["balance"] = json!("not a balance"),
                            13 => a["account_trading_mode"] = json!(2),
                            14 => a["positions"][0]["position"] = json!("-1"),
                            17 => { let duplicate=a["assets"][0].clone();a["assets"].as_array_mut().unwrap().push(duplicate); },
                            20 => a["assets"][1]["margin_balance"] = json!("1"),
                            21 => a["bo_positions"] = json!([{"market_id":70000}]),
                            22 => a["pending_unlocks"] = json!([{"asset_index":4,"amount":"5","unlock_timestamp":999}]),
                            23 => a["total_asset_value"] = json!("-20"),
                            _ => {}
                        }
                        json!({"code":200,"total":3,"accounts":[a],"next_cursor":if mode==2 {Value::Null}else{json!("next")}})
                    }
                }
            } else { panic!("Unexpected request {endpoint}") };
            if mode==8 && endpoint=="/api/v1/assetDetails" { response["asset_details"] = json!([]); }
            if mode==9 { response["code"] = json!(12345); response["message"] = json!("SECRET_PROVIDER_MESSAGE"); }
                let response = ResponseTemplate::new(200).set_body_json(response);
                if endpoint == "/api/v1/assetDetails" && observed.slow_prices.load(Ordering::SeqCst) {
                    response.set_delay(std::time::Duration::from_secs(1))
                } else { response }
        }).mount(&server).await;
        Self { server, state }
    }
    fn adapter(&self) -> Lighter {
        adapter(&config(&self.server.uri()))
    }
}

#[tokio::test]
async fn held_pool_reads_do_not_wait_for_independent_asset_prices() {
    let fixture = Fixture::new().await;
    fixture.state.slow_prices.store(true, Ordering::SeqCst);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("lighter", fixture.adapter().read_sources(100).await));
    let starts = fixture.state.starts.lock().unwrap();
    assert!(
        starts["pool"] < starts["/api/v1/assetDetails"] + std::time::Duration::from_millis(800)
    );
    assert_eq!(portfolio.total(), number("4320"));
}

#[tokio::test]
async fn paginated_main_and_subaccount_values_count_spot_equity_and_owned_pool_shares_once() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let head = adapter.head().await.unwrap();
    assert!(head.abs_diff(Timestamp::now().as_second() as u64) <= 1);
    assert!(
        fixture.server.received_requests().await.unwrap().is_empty(),
        "Local cadence must not poll an API"
    );
    let mut portfolio = Portfolio::default();
    for (cursor, total) in [(head, "4320"), (head + 30, "6320")] {
        assert!(
            portfolio.apply_batch("lighter", adapter.read_sources(cursor).await),
            "{:?}",
            portfolio.errors
        );
        assert_eq!(portfolio.total(), number(total));
        assert!(!portfolio.incomplete());
        assert_eq!(portfolio.sources.len(), 4);
        assert!(portfolio.sources.values().all(|s| s.state_cursor.is_none()));
        let spot = &portfolio.sources[&format!("lighter/{WALLET}/Spot")];
        assert!(spot.is_wallet());
        assert!(
            spot.positions
                .iter()
                .all(|p| p.trust == Some(TokenTrust::Listed))
        );
        assert_eq!(
            spot.positions[0].amount,
            Some(number("10")),
            "Do not add locked balance or perp margin"
        );
        assert_eq!(spot.positions[0].reserved_amount, Some(number("3")));
        assert!(spot.freshness.contains("Not historical or block-pinned"));
        let perps = &portfolio.sources[&format!("lighter/{WALLET}/Perpetuals")];
        assert_eq!(
            perps.positions.len(),
            2,
            "Do not count the pool operator's AUM"
        );
        assert_eq!(perps.positions[0].net_usd, Some(number("110")));
        assert!(perps.positions[0].details.contains("Long 1 ETH"));
        assert!(
            perps.positions[1]
                .details
                .contains("Short 1 ETH · isolated")
        );
        let pools = &portfolio.sources[&format!("lighter/{WALLET}/Public pools")];
        assert_eq!(
            pools
                .positions
                .iter()
                .filter_map(|p| p.net_usd)
                .sum::<Decimal>(),
            number("150")
        );
        portfolio.sample();
        assert_eq!(portfolio.history.back().unwrap().total_usd, number(total));
        fixture.state.high_price.store(true, Ordering::SeqCst);
    }
    let calls = fixture.state.calls.lock().unwrap();
    assert_eq!(
        calls["/api/v1/account"], 6,
        "Two wallet pages and one shared held-pool read per refresh"
    );
    assert_eq!(calls["/api/v1/assetDetails"], 2);
    let saved = SavedSnapshot::capture(&portfolio, None, Timestamp::now()).unwrap();
    let roundtrip: SavedSnapshot =
        serde_json::from_value(serde_json::to_value(saved).unwrap()).unwrap();
    assert_eq!(roundtrip.point.net_worth_usd, number("6320"));
    assert!(!roundtrip.point.partial);
    assert_eq!(roundtrip.point.chains["lighter"].state_cursor, None);
}

#[tokio::test]
async fn incomplete_malformed_and_failed_responses_retain_the_last_complete_refresh() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("lighter", adapter.read_sources(100).await));
    let old = serde_json::to_value(&portfolio.sources).unwrap();
    for mode in [1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17] {
        fixture.state.mode.store(mode, Ordering::SeqCst);
        assert!(
            !portfolio.apply_batch("lighter", adapter.read_sources(130).await),
            "mode {mode}"
        );
        assert_eq!(
            serde_json::to_value(&portfolio.sources).unwrap(),
            old,
            "mode {mode}"
        );
        assert_eq!(portfolio.total(), number("4320"));
        assert!(!format!("{:?}", portfolio.errors).contains("SECRET_PROVIDER_MESSAGE"));
    }
    fixture.state.mode.store(0, Ordering::SeqCst);
    assert!(portfolio.apply_batch("lighter", adapter.read_sources(160).await));
    assert!(portfolio.errors.is_empty());
}

#[tokio::test]
async fn missing_prices_and_unreconciled_claims_stay_visible_without_invented_values() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    for (mode, total, unpriced) in [
        (10, "320", 1),
        (20, "4210", 1),
        (21, "4210", 1),
        (22, "4320", 1),
        (23, "4190", 0),
    ] {
        fixture.state.mode.store(mode, Ordering::SeqCst);
        let mut portfolio = Portfolio::default();
        assert!(
            portfolio.apply_batch("lighter", adapter.read_sources(100).await),
            "{:?}",
            portfolio.errors
        );
        assert_eq!(portfolio.total(), number(total), "mode {mode}");
        assert_eq!(portfolio.unpriced(), unpriced, "mode {mode}");
        if mode == 23 {
            let margin = &portfolio.sources[&format!("lighter/{WALLET}/Perpetuals")].positions[0];
            assert_eq!(margin.debt_usd, Some(number("20")));
            assert_eq!(margin.assets_usd, Some(Decimal::ZERO));
        }
    }
}

#[tokio::test]
async fn filters_and_empty_complete_account_responses_use_normal_portfolio_semantics() {
    let fixture = Fixture::new().await;
    let mut c = config(&fixture.server.uri());
    c.tokens.ignore = vec!["lighter:1".into()];
    c.validate().unwrap();
    let adapter = adapter(&c);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("lighter", adapter.read_sources(100).await));
    assert_eq!(portfolio.total(), number("320"));
    fixture.state.mode.store(100, Ordering::SeqCst);
    assert!(portfolio.apply_batch("lighter", adapter.read_sources(130).await));
    assert_eq!(portfolio.total(), Decimal::ZERO);
    assert!(portfolio.sources.values().all(|s| s.positions.is_empty()));
    assert!(!portfolio.incomplete());
}

#[tokio::test]
async fn shared_prices_overlap_wallet_reads_and_failed_reads_keep_previous_values() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let serving = tokio::spawn(async move {
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                let mut headers = Vec::new();
                while !headers.ends_with(b"\r\n\r\n") { headers.push(socket.read_u8().await.unwrap()); }
                let path = std::str::from_utf8(&headers).unwrap().lines().next().unwrap().split_whitespace().nth(1).unwrap().split('?').next().unwrap();
                let body = if path.ends_with("/account") {
                    json!({"code":200,"total":0,"accounts":[]})
                } else {
                    assert!(path.ends_with("/assetDetails"));
                    json!({"code":200,"asset_details":[{"asset_id":3,"symbol":"USDC","index_price":"1"}]})
                }.to_string();
                // Neither response can finish until the other request arrives.
                barrier.wait().await;
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
    });
    let reader = adapter(&config(&url));
    let mut portfolio = Portfolio::default();
    let sources = tokio::time::timeout(std::time::Duration::from_secs(5), reader.read_sources(100))
        .await
        .expect("Price and wallet reads must overlap");
    assert!(portfolio.apply_batch("lighter", sources));
    serving.await.unwrap();
    let old = serde_json::to_value(&portfolio.sources).unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;
    let adapter = adapter(&config(&server.uri()));
    assert!(!portfolio.apply_batch("lighter", adapter.read_sources(130).await));
    assert_eq!(serde_json::to_value(&portfolio.sources).unwrap(), old);
}

#[tokio::test]
async fn initial_cooldown_and_slow_complete_reads_use_shared_timing_and_preserve_receipts() {
    use std::time::{Duration, Instant};
    let server = MockServer::start().await;
    let began = Arc::new(Mutex::new(None::<Instant>));
    let clock = began.clone();
    Mock::given(method("GET")).respond_with(move |request: &Request| {
        let mut started = clock.lock().unwrap();
        let started = started.get_or_insert_with(Instant::now);
        if started.elapsed() < Duration::from_secs(3) {
            return ResponseTemplate::new(429).insert_header("Retry-After", "3");
        }
        let body = if request.url.path().ends_with("/account") {
            json!({"code":200,"total":0,"accounts":[]})
        } else {
            json!({"code":200,"asset_details":[{"asset_id":3,"symbol":"USDC","index_price":"1"}]})
        };
        ResponseTemplate::new(200).set_body_json(body)
    }).mount(&server).await;
    let c = config(&server.uri());
    let reader = adapter(&c);
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("lighter", reader.read_sources(100).await),
        "{:?}",
        portfolio.errors
    );
    assert!(began.lock().unwrap().unwrap().elapsed() >= Duration::from_secs(3));
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/account"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(21))
                .set_body_json(json!({"code":200,"total":0,"accounts":[]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/assetDetails"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"code":200,"asset_details":[{"asset_id":3,"symbol":"USDC","index_price":"1"}]}),
        ))
        .mount(&server)
        .await;
    assert!(
        portfolio.apply_batch("lighter", reader.read_sources(130).await),
        "{:?}",
        portfolio.errors
    );
    assert!(
        portfolio
            .sources
            .values()
            .all(|source| source.cursor == 130)
    );
    let receipt = portfolio
        .sources
        .values()
        .map(|source| source.fetched_at)
        .min()
        .unwrap();
    assert!(
        jiff::Timestamp::now() - receipt >= jiff::SignedDuration::from_secs(20),
        "The first successful response must retain its original receipt time"
    );
}

#[test]
fn settings_register_lighter_validate_bounds_and_reject_case_insensitive_duplicate_wallets() {
    let c = config("https://mainnet.zklighter.elliot.ai");
    c.validate().unwrap();
    let runtimes = tracker::adapters(&c).unwrap();
    assert_eq!(runtimes[0].id, "lighter");
    assert_eq!(runtimes[0].refresh_every, 30);
    let ChainSettings::Lighter(chain) = &c.chains["lighter"] else {
        panic!()
    };
    for name in [
        "refresh_every_seconds",
        "max_in_flight",
        "max_accounts_per_wallet",
        "poll_interval_ms",
    ] {
        let mut invalid = config("https://mainnet.zklighter.elliot.ai");
        let ChainSettings::Lighter(chain) = invalid.chains.get_mut("lighter").unwrap() else {
            panic!()
        };
        match name {
            "refresh_every_seconds" => chain.refresh_every_seconds = 0,
            "max_in_flight" => chain.max_in_flight = 0,
            "max_accounts_per_wallet" => chain.max_accounts_per_wallet = 0,
            _ => chain.poll_interval_ms = 0,
        }
        assert!(invalid.validate().is_err(), "{name}");
    }
    let mut duplicate = chain.clone();
    let mut wallet = duplicate.wallets[0].clone();
    wallet.address = wallet.address.replace("aa", "AA");
    duplicate.wallets.push(wallet);
    assert!(duplicate.validate().is_err());
}

#[tokio::test]
async fn live_view_shows_balance_age_and_filters_the_graph_to_lighter() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("lighter", adapter.read_sources(1794110400).await));
    portfolio.chains.insert(
        "lighter".into(),
        crypto_portfolio_tui::model::ChainStatus {
            progress: None,
            cursor: Some(1794110400),
            next_refresh_cursor: Some(1794110430),
            last_head_at: Some(Timestamp::now()),
            ..Default::default()
        },
    );
    portfolio.sample();
    let mut view = View {
        chain: Some("lighter".into()),
        ..Default::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 44)).unwrap();
    terminal
        .draw(|f| {
            ui::draw(
                f,
                &portfolio,
                &mut view,
                &Default::default(),
                &Default::default(),
                false,
            )
        })
        .unwrap();
    let text = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(text.contains("data "));
    assert!(text.contains("Due"));
    assert!(text.contains("Account #10"));
    assert!(text.contains("$4320.00"));
    assert!(!text.contains("head block"));
}

#[tokio::test]
async fn wallet_selection_limits_lighter_account_discovery_before_requests() {
    let fixture = Fixture::new().await;
    let mut adapter = fixture.adapter();
    adapter
        .config
        .wallets
        .push(crypto_portfolio_tui::config::Wallet {
            label: "Other".into(),
            address: "0x00000000000000000000000000000000000000cc".into(),
        });
    assert_eq!(adapter.wallet_addresses().len(), 2);
    let selected = adapter.for_wallet(WALLET).unwrap();
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_scoped_batch(
        "lighter",
        Some(WALLET),
        selected.read_sources(100).await
    ));
    assert!(
        portfolio
            .sources
            .values()
            .all(|source| source.wallet == WALLET)
    );
    assert!(adapter.for_wallet("unconfigured").is_none());
}
