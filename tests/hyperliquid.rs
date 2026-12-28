use crypto_portfolio_tui::{
    chains::hyperliquid::{HYPE, Hyperliquid, USDC},
    config::{ChainSettings, Config},
    model::Portfolio,
    tracker::{self, ChainAdapter},
    ui::{self, View},
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    str::FromStr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

const WALLET: &str = "0x00000000000000000000000000000000000000aa";
const VAULT: &str = "0x00000000000000000000000000000000000000bb";
const USDH: &str = "0x11111111111111111111111111111111";

fn number(value: &str) -> Decimal {
    Decimal::from_str(value).unwrap()
}

fn config(url: &str) -> Config {
    toml::from_str(&format!(
        r#"[[wallets]]
label="Sample"
address="{WALLET}"
chains = ["hyperliquid"]


[chains.hyperliquid]
api_url = "{url}"
rpc_url = "{url}/rpc"
"#
    ))
    .unwrap()
}

fn adapter(config: &Config) -> Hyperliquid {
    let ChainSettings::Hyperliquid(chain) = &config.chains["hyperliquid"] else {
        panic!()
    };
    Hyperliquid::new(chain.clone(), config.tokens.clone()).unwrap()
}

#[derive(Default)]
struct State {
    calls: Mutex<BTreeMap<String, usize>>,
    mode: AtomicU8,
    high_price: AtomicBool,
    missing_price: AtomicBool,
    bad_metadata: AtomicBool,
    failed_vaults: AtomicBool,
    stale: AtomicBool,
    negative_hype: AtomicBool,
    borrow: AtomicBool,
    agent: AtomicBool,
    wrong_network: AtomicBool,
    mode_changed: AtomicBool,
    slow_directories: AtomicBool,
    flip_mode_on_financial: AtomicBool,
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
        Mock::given(method("POST"))
            .and(path("/rpc"))
            .respond_with(move |r: &Request| {
                let body: Value = r.body_json().unwrap();
                let name = body["method"].as_str().unwrap();
                *observed
                    .calls
                    .lock()
                    .unwrap()
                    .entry(name.into())
                    .or_default() += 1;
                let result = match name {
                    "eth_chainId" => json!(if observed.wrong_network.load(Ordering::SeqCst) {
                        "0x1"
                    } else {
                        "0x3e7"
                    }),
                    "eth_call" => {
                        assert_eq!(
                            body["params"][0]["to"],
                            "0x0000000000000000000000000000000000000809"
                        );
                        assert_eq!(body["params"][0]["data"], "0x");
                        json!(format!("0x{:064x}", 1000))
                    }
                    _ => panic!("Unexpected RPC {name}"),
                };
                ResponseTemplate::new(200)
                    .set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result}))
            })
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("POST")).and(path("/info")).respond_with(move |r:&Request| {
            let body:Value=r.body_json().unwrap();
            let name=body["type"].as_str().unwrap();
            observed.starts.lock().unwrap().entry(name.into()).or_insert_with(std::time::Instant::now);
            *observed.calls.lock().unwrap().entry(name.into()).or_default()+=1;
            if !["spotMetaAndAssetCtxs","perpDexs","allPerpMetas"].contains(&name) {
                assert_eq!(body["user"],WALLET);
            }
            if name=="userVaultEquities" && observed.failed_vaults.load(Ordering::SeqCst) {return ResponseTemplate::new(400);}
            if name=="spotClearinghouseState" && observed.flip_mode_on_financial.swap(false, Ordering::SeqCst) { observed.mode.store(1, Ordering::SeqCst); }
            let result=match name {
                "perpDexs"=>json!([null,{"name":"xyz"}]),
                "allPerpMetas"=>json!([
                    {"universe":[{"name":"BTC"}],"collateralToken":0},
                    {"universe":[{"name":"xyz:TSLA"}],"collateralToken":360}
                ]),
                "spotMetaAndAssetCtxs"=>{
                    let mut metadata=json!([
                        {"tokens":[
                            {"index":0,"tokenId":USDC,"name":"USDC"},
                            {"index":150,"tokenId":HYPE,"name":"HYPE"},
                            {"index":360,"tokenId":USDH,"name":"USDH"}
                        ],"universe":[
                            {"index":107,"name":"@107","tokens":[150,0]},
                            {"index":300,"name":"@300","tokens":[360,0]}
                        ]},
                        [
                            {"coin":"@300","markPx":"0.98"},
                            {"coin":"@107","markPx":if observed.high_price.load(Ordering::SeqCst) {"20"}else{"10"}}
                        ]
                    ]);
                    if observed.missing_price.load(Ordering::SeqCst) {metadata[1][1]["markPx"]=Value::Null;}
                    if observed.bad_metadata.load(Ordering::SeqCst) {metadata[0]["tokens"][0]["tokenId"]=json!(USDH);}
                    metadata
                },
                "userAbstraction"=>json!(match observed.mode.load(Ordering::SeqCst) {0=>"default",1=>"unifiedAccount",2=>"portfolioMargin",_=>"dexAbstraction"}),
                "userRole"=>json!({"role":if observed.agent.load(Ordering::SeqCst){"agent"}else{"user"}}),
                "spotClearinghouseState"=>json!({"portfolioMarginEnabled":observed.mode_changed.load(Ordering::SeqCst),"balances":[
                    {"coin":"USDC","token":0,"total":"100","hold":"25"},
                    {"coin":"HYPE","token":150,"total":if observed.negative_hype.load(Ordering::SeqCst){"-2"}else{"2"},"hold":"0"}
                ]}),
                "clearinghouseState"=>{
                    let native=body["dex"]=="";
                    json!({"marginSummary":{"accountValue":if native{"50"}else{"10"},"totalMarginUsed":"25","totalNtlPos":"10000"},
                        "crossMarginSummary":{"accountValue":"50"},"withdrawable":"999999",
                        "time":Timestamp::now().as_millisecond()-if observed.stale.load(Ordering::SeqCst){120000}else{0},
                        "assetPositions":[{"position":{"coin":if native{"BTC"}else{"xyz:TSLA"},"szi":"-1","unrealizedPnl":"15","positionValue":"10000","entryPx":"10015","leverage":{"type":"cross","value":5},"marginUsed":"25","liquidationPx":"11000"}}]})
                },
                "userVaultEquities"=>json!([{"vaultAddress":VAULT,"equity":"7","lockedUntilTimestamp":0}]),
                "delegatorSummary"=>json!({"delegated":"1","undelegated":"0.5","totalPendingWithdrawal":"0.25","nPendingWithdrawals":1}),
                "borrowLendUserState"=>json!({"tokenToState":[[0,{"supply":{"value":"0"},"borrow":{"value":if observed.borrow.load(Ordering::SeqCst){"2"}else{"0"}}}]],"health":"healthy"}),
                _=>panic!("Unexpected Info request {name}"),
            };
            let response = ResponseTemplate::new(200).set_body_json(result);
            if observed.slow_directories.load(Ordering::SeqCst) && ["perpDexs","allPerpMetas"].contains(&name) {
                response.set_delay(std::time::Duration::from_secs(1))
            } else { response }
        }).mount(&server).await;
        Self { server, state }
    }

    fn adapter(&self) -> Hyperliquid {
        adapter(&config(&self.server.uri()))
    }
}

#[tokio::test]
async fn account_and_borrow_reads_do_not_wait_for_perp_directories_or_positions() {
    let fixture = Fixture::new().await;
    fixture.state.slow_directories.store(true, Ordering::SeqCst);
    fixture.state.mode.store(2, Ordering::SeqCst);
    let adapter = fixture.adapter();
    let (_, sources) = tokio::join!(adapter.bootstrap(), adapter.read_sources(1000));
    assert!(sources.iter().all(|(_, source)| source.is_ok()));
    let starts = fixture.state.starts.lock().unwrap();
    let directory = starts["perpDexs"];
    assert!(starts["userRole"] < directory + std::time::Duration::from_secs(1));
    assert!(starts["borrowLendUserState"] < starts["clearinghouseState"]);
    assert_eq!(fixture.state.calls.lock().unwrap()["perpDexs"], 1);
    assert_eq!(
        fixture.state.calls.lock().unwrap()["borrowLendUserState"],
        1
    );
}

#[tokio::test]
async fn classic_equity_counts_total_spot_once_and_excludes_perp_notional_and_duplicate_pnl() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let (_, head) = tokio::join!(ChainAdapter::bootstrap(&adapter), adapter.head());
    assert_eq!(head.unwrap(), 1000);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("hyperliquid", adapter.read_sources(1000).await));
    assert_eq!(portfolio.total(), number("204.30"));
    assert!(!portfolio.incomplete());
    let spot = &portfolio.sources[&format!("hyperliquid/{WALLET}/Spot")];
    assert!(spot.is_wallet());
    assert_eq!(spot.state_cursor, None);
    assert!(spot.freshness.contains("not historical or block-pinned"));
    assert_eq!(
        spot.positions
            .iter()
            .find(|p| p.id == USDC)
            .unwrap()
            .reserved_amount,
        Some(number("25"))
    );
    assert_eq!(
        spot.positions
            .iter()
            .find(|p| p.id == HYPE)
            .unwrap()
            .net_usd,
        Some(number("20"))
    );
    let perps = &portfolio.sources[&format!("hyperliquid/{WALLET}/Perpetuals")];
    assert_eq!(perps.positions[0].net_usd, Some(number("50")));
    assert_eq!(perps.positions[1].net_usd, Some(number("9.8")));
    assert!(perps.positions[0].details.contains("signed size -1"));
    assert_eq!(
        portfolio.sources[&format!("hyperliquid/{WALLET}/Staking")].positions[0].net_usd,
        Some(number("17.5"))
    );
    portfolio.sample();
    assert_eq!(portfolio.history[0].total_usd, number("204.30"));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(150, 45)).unwrap();
    terminal
        .draw(|frame| {
            ui::draw(
                frame,
                &portfolio,
                &mut View {
                    chain: Some("hyperliquid".into()),
                    ..Default::default()
                },
                &Default::default(),
                &Default::default(),
                false,
            )
        })
        .unwrap();
    let screen = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(screen.contains("data "));
    assert!(screen.contains("HYPE"));
}

#[tokio::test]
async fn unified_trading_equity_uses_spot_without_adding_margin_equity_twice() {
    let fixture = Fixture::new().await;
    fixture.state.mode.store(1, Ordering::SeqCst);
    let adapter = fixture.adapter();
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("hyperliquid", adapter.read_sources(1000).await));
    assert_eq!(portfolio.total(), number("144.5"));
    assert!(
        portfolio.sources[&format!("hyperliquid/{WALLET}/Perpetuals")]
            .positions
            .iter()
            .all(|p| p.net_usd == Some(Decimal::ZERO))
    );
}

#[tokio::test]
async fn portfolio_margin_borrow_claims_remain_explicitly_unpriced() {
    let fixture = Fixture::new().await;
    fixture.state.mode.store(2, Ordering::SeqCst);
    fixture.state.borrow.store(true, Ordering::SeqCst);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("hyperliquid", fixture.adapter().read_sources(1000).await));
    assert!(portfolio.incomplete());
    let position = &portfolio.sources[&format!("hyperliquid/{WALLET}/Borrow/Lend")].positions[0];
    assert_eq!(position.net_usd, None);
    assert!(position.details.contains("accrued borrow 2"));
    assert!(
        position
            .valuation_error
            .as_ref()
            .unwrap()
            .contains("omitted debt")
    );
}

#[tokio::test]
async fn directories_reuse_bootstrap_but_balances_and_prices_refresh() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("hyperliquid", adapter.read_sources(1000).await));
    fixture.state.high_price.store(true, Ordering::SeqCst);
    assert!(portfolio.apply_batch("hyperliquid", adapter.read_sources(1100).await));
    assert_eq!(portfolio.total(), number("241.80"));
    let calls = fixture.state.calls.lock().unwrap();
    for name in ["perpDexs", "allPerpMetas", "eth_chainId"] {
        assert_eq!(calls[name], 1, "{name}");
    }
    assert_eq!(calls["userAbstraction"], 4);
    for name in [
        "spotMetaAndAssetCtxs",
        "spotClearinghouseState",
        "userVaultEquities",
        "delegatorSummary",
    ] {
        assert_eq!(calls[name], 2, "{name}");
    }
}

#[tokio::test]
async fn failed_reader_stale_state_and_invalid_metadata_retain_previous_complete_snapshot() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("hyperliquid", adapter.read_sources(1000).await));
    for flag in [
        &fixture.state.failed_vaults,
        &fixture.state.stale,
        &fixture.state.bad_metadata,
    ] {
        flag.store(true, Ordering::SeqCst);
        assert!(!portfolio.apply_batch("hyperliquid", adapter.read_sources(1100).await));
        assert_eq!(portfolio.total(), number("204.30"));
        assert!(portfolio.sources.values().all(|s| s.cursor == 1000));
        flag.store(false, Ordering::SeqCst);
    }
    assert!(portfolio.apply_batch("hyperliquid", adapter.read_sources(1200).await));
    assert!(portfolio.errors.is_empty());
}

#[tokio::test]
async fn missing_marks_preserve_spot_and_staked_balances_as_unpriced() {
    let fixture = Fixture::new().await;
    fixture.state.missing_price.store(true, Ordering::SeqCst);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("hyperliquid", fixture.adapter().read_sources(1000).await));
    assert_eq!(portfolio.unpriced(), 2);
    assert_eq!(portfolio.total(), number("166.8"));
    let spot = &portfolio.sources[&format!("hyperliquid/{WALLET}/Spot")];
    assert_eq!(
        spot.positions.iter().find(|p| p.id == HYPE).unwrap().amount,
        Some(number("2"))
    );
}

#[tokio::test]
async fn ignore_cannot_remove_negative_spot_balances_and_agents_are_rejected() {
    let fixture = Fixture::new().await;
    fixture.state.negative_hype.store(true, Ordering::SeqCst);
    let mut config = config(&fixture.server.uri());
    config.tokens.ignore.push(HYPE.into());
    let adapter = adapter(&config);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("hyperliquid", adapter.read_sources(1000).await));
    assert_eq!(portfolio.total(), number("164.30"));
    let position = portfolio.sources[&format!("hyperliquid/{WALLET}/Spot")]
        .positions
        .iter()
        .find(|p| p.id == HYPE)
        .unwrap();
    assert!(!position.ignored);
    assert_eq!(position.debt_usd, Some(number("20")));
    fixture.state.agent.store(true, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("hyperliquid", adapter.read_sources(1100).await));
    assert!(portfolio.errors["hyperliquid/snapshot"].contains("agent"));
}

#[test]
fn config_accepts_core_token_ids_and_rejects_duplicate_addresses_and_invalid_cadence() {
    let mut config = config("https://api.example.com");
    config.tokens.include.push(HYPE.into());
    config.validate().unwrap();
    assert_eq!(tracker::adapters(&config).unwrap()[0].refresh_every, 100);
    let ChainSettings::Hyperliquid(chain) = config.chains.get_mut("hyperliquid").unwrap() else {
        panic!()
    };
    let mut duplicate = chain.wallets[0].clone();
    duplicate.address = "0x00000000000000000000000000000000000000AA".into();
    chain.wallets.push(duplicate);
    assert!(
        chain
            .validate()
            .unwrap_err()
            .to_string()
            .contains("Duplicate")
    );
    chain.wallets.pop();
    chain.refresh_every_blocks = 0;
    assert!(chain.validate().is_err());
}

#[tokio::test]
async fn wrong_network_legacy_modes_and_mode_changes_cannot_publish_misleading_equity() {
    let fixture = Fixture::new().await;
    fixture.state.wrong_network.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter();
    assert!(
        adapter
            .head()
            .await
            .unwrap_err()
            .to_string()
            .contains("999")
    );
    fixture.state.wrong_network.store(false, Ordering::SeqCst);
    assert_eq!(adapter.head().await.unwrap(), 1000);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("hyperliquid", adapter.read_sources(1000).await));
    fixture.state.mode.store(3, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("hyperliquid", adapter.read_sources(1100).await));
    assert!(portfolio.errors["hyperliquid/snapshot"].contains("Legacy"));
    fixture.state.mode.store(0, Ordering::SeqCst);
    fixture.state.mode_changed.store(true, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("hyperliquid", adapter.read_sources(1200).await));
    assert!(portfolio.errors["hyperliquid/snapshot"].contains("mode changed"));
    assert_eq!(portfolio.total(), number("204.30"));
}

#[tokio::test]
async fn wallet_only_configuration_skips_perp_directories_vaults_and_staking_requests() {
    let fixture = Fixture::new().await;
    let mut config = config(&fixture.server.uri());
    let ChainSettings::Hyperliquid(chain) = config.chains.get_mut("hyperliquid").unwrap() else {
        panic!()
    };
    chain.perpetuals = false;
    chain.vaults = false;
    chain.staking = false;
    let adapter = adapter(&config);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("hyperliquid", adapter.read_sources(1000).await));
    assert_eq!(portfolio.sources.len(), 1);
    assert_eq!(portfolio.total(), number("120"));
    let calls = fixture.state.calls.lock().unwrap();
    for request in [
        "perpDexs",
        "allPerpMetas",
        "clearinghouseState",
        "userVaultEquities",
        "delegatorSummary",
    ] {
        assert!(!calls.contains_key(request), "Unexpected request {request}");
    }
}

#[tokio::test]
async fn wallet_selection_limits_hypercore_user_requests_before_collection() {
    let fixture = Fixture::new().await;
    let mut adapter = adapter(&config(&fixture.server.uri()));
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
        "hyperliquid",
        Some(WALLET),
        selected.read_sources(1000).await
    ));
    assert!(
        portfolio
            .sources
            .values()
            .all(|source| source.wallet == WALLET)
    );
    assert!(adapter.for_wallet("unconfigured").is_none());
    for request in fixture.server.received_requests().await.unwrap() {
        let body: Value = request.body_json().unwrap();
        if let Some(user) = body["user"].as_str() {
            assert_eq!(user, WALLET);
        }
    }
}

#[tokio::test]
async fn a_mode_change_after_identity_loading_cannot_double_count_trading_equity() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("hyperliquid", adapter.read_sources(1000).await));
    let before = serde_json::to_value(&portfolio.sources).unwrap();
    fixture
        .state
        .flip_mode_on_financial
        .store(true, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("hyperliquid", adapter.read_sources(1100).await));
    assert!(portfolio.errors["hyperliquid/snapshot"].contains("account mode changed"));
    assert_eq!(serde_json::to_value(&portfolio.sources).unwrap(), before);
}
