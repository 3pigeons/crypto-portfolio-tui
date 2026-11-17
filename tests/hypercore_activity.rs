//! Core account actions and ledger events share the existing activity pipeline.
use crypto_portfolio_tui::{
    activity::{ActivityClient, TransactionStatus},
    chains::hyperliquid::Hyperliquid,
    config::{ChainSettings, Config},
    model::Portfolio,
    tracker::{self, ChainAdapter},
    ui::{self, View, historical::HistoricalFocus},
};
use jiff::Timestamp;
use ratatui::{Terminal, backend::TestBackend};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};
const WALLET: &str = "0x00000000000000000000000000000000000000aa";
const OTHER: &str = "0x00000000000000000000000000000000000000bb";
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "core-activity-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn hash(n: u64) -> String {
    format!("0x{n:064x}")
}
fn action(n: u64, time: i64, action: Value) -> Value {
    json!({"time":time,"user":WALLET,"action":action,"block":1000+n,"hash":hash(n),"error":null})
}
fn event(n: u64, time: i64, delta: Value) -> Value {
    json!({"time":time,"hash":hash(n),"delta":delta})
}
fn config(url: &str) -> Config {
    toml::from_str(&format!(
        r#"[[wallets]]
label="Core"
address="{WALLET}"
chains = ["hyperliquid"]


[chains.hyperliquid]
api_url="{url}"
explorer_url="{url}/explorer"
rpc_url="{url}/rpc"
"#
    ))
    .unwrap()
}
fn reader(c: &Config) -> Hyperliquid {
    let ChainSettings::Hyperliquid(c) = &c.chains["hyperliquid"] else {
        panic!()
    };
    Hyperliquid::new(c.clone(), Default::default()).unwrap()
}
struct State {
    actions: Value,
    ledger: Value,
    calls: BTreeMap<String, usize>,
    wrong_network: bool,
}
struct Fixture {
    server: MockServer,
    state: Arc<Mutex<State>>,
}
impl Fixture {
    async fn new(actions: Vec<Value>, ledger: Vec<Value>) -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(Mutex::new(State {
            actions: json!({"type":"userDetails","txs":actions}),
            ledger: json!(ledger),
            calls: BTreeMap::new(),
            wrong_network: false,
        }));
        let observed = state.clone();
        Mock::given(method("POST")).respond_with(move |req:&Request| {
            let body:Value=req.body_json().unwrap();let mut s=observed.lock().unwrap();
            let name=body["type"].as_str().or_else(||body["method"].as_str()).unwrap().to_owned();
            *s.calls.entry(name.clone()).or_default()+=1;
            let response=match req.url.path() {
                "/rpc"=> {assert_eq!(name,"eth_chainId");json!({"id":1,"jsonrpc":"2.0","result":if s.wrong_network {"0x1"}else{"0x3e7"}})},
                "/explorer"=> {assert_eq!(name,"userDetails");assert!(body.get("limit").is_none());s.actions.clone()},
                "/info"=> {
                    assert_eq!(name,"userNonFundingLedgerUpdates");
                    assert!(body.get("startTime").is_none(),"Use the API's recent page, not an epoch scan");
                    s.ledger.clone()
                }
                other=>panic!("Unexpected network request {other}"),
            };
            ResponseTemplate::new(200).set_body_json(response)
        }).mount(&server).await;
        Self { server, state }
    }
    fn config(&self) -> Config {
        config(&self.server.uri())
    }
}
#[tokio::test]
async fn core_merges_account_actions_and_incoming_ledger_without_extra_metadata_or_trade_reads() {
    let order = action(
        1,
        1000,
        json!({"type":"order","orders":[{"a":75,"b":true,"s":"2","p":"10"}],"grouping":"na"}),
    );
    let mut cancel = action(
        2,
        2000,
        json!({"type":"cancel","cancels":[{"a":75,"o":123}]}),
    );
    cancel["error"] = json!("Order already canceled");
    let mut incoming = action(
        3,
        3000,
        json!({"type":"spotSend","destination":WALLET,"token":"HYPE:0x123","amount":"3"}),
    );
    incoming["user"] = json!(OTHER);
    let ledger = vec![
        event(
            3,
            3000,
            json!({
                "type":"spotTransfer", "user":OTHER, "destination":WALLET,
                "token":"HYPE", "amount":"3", "fee":"0", "feeToken":"HYPE",
            }),
        ),
        event(4, 4000, json!({"type":"deposit", "usdc":"25"})),
        // A matching posted record cannot overwrite the action's failure.
        event(2, 2000, json!({"type":"withdraw", "usdc":"1"})),
    ];
    let f = Fixture::new(vec![order, cancel, incoming], ledger).await;
    let r = reader(&f.config());
    assert!(f.state.lock().unwrap().calls.is_empty());
    let txs = r.recent_transactions(WALLET, 10).await.unwrap();
    assert_eq!(
        txs.len(),
        4,
        "Same-hash action and ledger update are one row"
    );
    assert_eq!(txs[0].summary, "Deposit 25 USDC");
    assert_eq!(txs[0].slot, None);
    assert_eq!(txs[1].summary, "Received 3 HYPE");
    assert_eq!(txs[1].slot, Some(1003));
    let d = txs[1].details.as_ref().unwrap();
    assert_eq!(d.wallet_signed, None);
    assert!(d.notes.iter().any(|n| n.contains("Acting account:")));
    assert_eq!(txs[2].status, TransactionStatus::Failed);
    assert_eq!(txs[2].summary, "Cancel 1 order");
    assert!(
        txs[2]
            .details
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("already canceled")
    );
    assert_eq!(txs[3].summary, "Place 1 order");
    let d = txs[3].details.as_ref().unwrap();
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("does not imply a trade fill"))
    );
    assert!(d.balance_changes.is_empty());
    assert!(d.fee.is_none());
    let calls = &f.state.lock().unwrap().calls;
    assert_eq!(
        calls,
        &BTreeMap::from([
            ("eth_chainId".into(), 1),
            ("userDetails".into(), 1),
            ("userNonFundingLedgerUpdates".into(), 1)
        ])
    );
}
#[tokio::test]
async fn latest_ten_are_kept_per_wallet_including_events_without_fabricated_hashes_or_blocks() {
    let actions = (1..=14)
        .map(|n| {
            action(
                n,
                n as i64 * 1000,
                json!({"type":"approveAgent","agentAddress":OTHER}),
            )
        })
        .collect();
    let f = Fixture::new(
        actions,
        vec![
            event(
                0,
                15000,
                json!({"type":"cStakingTransfer","amount":"5","token":"HYPE"}),
            ),
            event(
                0,
                16000,
                json!({"type":"spotGenesis","amount":"7","token":"TOKEN"}),
            ),
            event(
                0,
                16000,
                json!({"type":"spotGenesis","amount":"7","token":"TOKEN"}),
            ),
        ],
    )
    .await;
    let cfg = f.config();
    assert_eq!(cfg.activity.transactions_per_wallet, 10);
    let dir = Directory::new();
    let runtimes = tracker::adapters(&cfg).unwrap();
    let client = ActivityClient::new(&cfg, &runtimes, dir.0.join("cache.json")).unwrap();
    let data = client.refresh(client.cached()).await;
    let w = &data.wallets[&format!("hyperliquid/{WALLET}")];
    assert!(w.error.is_none());
    assert_eq!(w.transactions.len(), 10);
    assert_eq!(
        w.transactions[0].at,
        Some(Timestamp::from_millisecond(16000).unwrap())
    );
    assert!(w.transactions[0].signature.starts_with("core-event:"));
    assert!(w.transactions[1].signature.starts_with("core-event:"));
    assert_ne!(w.transactions[0].signature, w.transactions[1].signature);
    assert_eq!(w.transactions[0].slot, None);
    let reloaded = client.cached();
    assert_eq!(
        reloaded.wallets[&w.key()].transactions[0].signature,
        w.transactions[0].signature
    );
}
#[tokio::test]
async fn core_missing_booleans_and_new_actions_remain_honest_and_unknown_metadata_is_visible() {
    let f = Fixture::new(
        vec![
            action(1, 1000, json!({"type":"vaultTransfer"})),
            action(2, 2000, json!({"type":"tokenDelegate"})),
            action(3, 3000, json!({"type":"usdClassTransfer"})),
            action(4, 4000, json!({"type":"futureAction","newField":"keep me"})),
            action(
                6,
                500,
                json!({"type":"spotSend","destination":OTHER,"token":"xyz:TOKEN","amount":"2"}),
            ),
        ],
        vec![event(
            5,
            5000,
            json!({"type":"futureLedger","newField":"also keep me"}),
        )],
    )
    .await;
    let txs = reader(&f.config())
        .recent_transactions(WALLET, 10)
        .await
        .unwrap();
    for (hash, summary) in [
        (1, "Vault transfer"),
        (2, "Update HYPE delegation"),
        (3, "Move USDC between spot/perps"),
        (4, "Core action: futureAction"),
    ] {
        assert_eq!(
            txs.iter()
                .find(|t| t.signature == self::hash(hash))
                .unwrap()
                .summary,
            summary
        );
    }
    assert_eq!(
        txs.iter().find(|t| t.signature == hash(6)).unwrap().summary,
        "Sent 2 xyz:TOKEN"
    );
    assert_eq!(txs[0].summary, "Core ledger: futureLedger");
    assert!(
        txs[0]
            .details
            .as_ref()
            .unwrap()
            .notes
            .iter()
            .any(|n| n.contains("also keep me"))
    );
}
#[tokio::test]
async fn source_failures_and_malformed_core_history_retain_the_prior_wallet_snapshot() {
    let f = Fixture::new(vec![action(1, 1000, json!({"type":"cWithdraw"}))], vec![]).await;
    let cfg = f.config();
    let dir = Directory::new();
    let runtimes = tracker::adapters(&cfg).unwrap();
    let client = ActivityClient::new(&cfg, &runtimes, dir.0.join("cache.json")).unwrap();
    let mut data = client.refresh(client.cached()).await;
    let key = format!("hyperliquid/{WALLET}");
    let fetched = data.wallets[&key].fetched_at;
    for (actions, ledger) in [
        (json!({"type":"wrong","txs":[]}), json!([])),
        (
            json!({"type":"userDetails","txs":[]}),
            json!({"error":"https://secret.example/?api-key=hidden"}),
        ),
        (
            json!({"type":"userDetails","txs":[{"hash":hash(1),"time":1000,"user":WALLET,"action":{"type":"order"},"error":null}]}),
            json!([]),
        ),
        (
            json!({"type":"userDetails","txs":[]}),
            json!([{"hash":hash(0),"delta":{"type":"deposit"}}]),
        ),
    ] {
        {
            let mut s = f.state.lock().unwrap();
            s.actions = actions;
            s.ledger = ledger;
        }
        data = client.refresh(data).await;
        let wallet = &data.wallets[&key];
        assert_eq!(wallet.transactions.len(), 1);
        assert_eq!(wallet.transactions[0].signature, hash(1));
        assert_eq!(wallet.fetched_at, fetched);
        let error = wallet.error.as_deref().unwrap();
        assert!(!error.contains("secret.example"));
        assert!(!error.contains("hidden"));
    }
}
#[tokio::test]
async fn wrong_network_is_rejected_before_history_requests_and_explorer_urls_are_validated() {
    let f = Fixture::new(vec![], vec![]).await;
    f.state.lock().unwrap().wrong_network = true;
    assert!(
        reader(&f.config())
            .recent_transactions(WALLET, 10)
            .await
            .unwrap_err()
            .to_string()
            .contains("chain ID 999")
    );
    assert_eq!(f.state.lock().unwrap().calls.len(), 1);
    let mut cfg = f.config();
    let ChainSettings::Hyperliquid(c) = cfg.chains.get_mut("hyperliquid").unwrap() else {
        panic!()
    };
    c.explorer_url = "file:///wrong".into();
    assert!(cfg.validate().is_err());
}
#[tokio::test]
async fn lowering_the_default_truncates_old_caches_and_preserves_legacy_numeric_slots_and_missing_notes()
 {
    let f = Fixture::new(
        (1..=15)
            .map(|n| action(n, n as i64 * 1000, json!({"type":"cancel","cancels":[]})))
            .collect(),
        vec![],
    )
    .await;
    let mut cfg = f.config();
    cfg.activity.transactions_per_wallet = 50;
    let dir = Directory::new();
    let path = dir.0.join("cache.json");
    let runtimes = tracker::adapters(&cfg).unwrap();
    let old = ActivityClient::new(&cfg, &runtimes, path.clone()).unwrap();
    old.refresh(old.cached()).await;
    let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for wallet in value["data"]["wallets"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        for tx in wallet["transactions"].as_array_mut().unwrap() {
            assert!(tx["slot"].is_number());
            tx["details"].as_object_mut().unwrap().remove("notes");
        }
    }
    fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let client = ActivityClient::new(&f.config(), &runtimes, path).unwrap();
    let data = client.cached();
    let wallet = &data.wallets[&format!("hyperliquid/{WALLET}")];
    assert_eq!(wallet.transactions.len(), 10);
    assert_eq!(wallet.transactions[0].slot, Some(1015));
    assert!(
        wallet.transactions[0]
            .details
            .as_ref()
            .unwrap()
            .notes
            .is_empty()
    );
}
#[tokio::test]
async fn compact_history_shows_core_action_labels_and_ledger_events_without_slot_zero() {
    let f = Fixture::new(
        vec![action(1, 1000, json!({"type":"order","orders":[]}))],
        vec![event(
            0,
            2000,
            json!({"type":"cStakingTransfer","amount":"5","token":"HYPE"}),
        )],
    )
    .await;
    let cfg = f.config();
    let dir = Directory::new();
    let client = ActivityClient::new(
        &cfg,
        &tracker::adapters(&cfg).unwrap(),
        dir.0.join("cache.json"),
    )
    .unwrap();
    let mut view = View::default();
    view.historical.enabled = true;
    view.historical.focus = HistoricalFocus::Activity;
    view.activity.available = true;
    view.activity.data = client.refresh(client.cached()).await;
    view.activity.limit = 10;
    view.activity.move_selection(false, 0);
    for (width, height) in [(160, 44), (70, 23)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| {
                ui::draw(
                    f,
                    &Portfolio::default(),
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
        assert!(text.contains("core/0x0000"));
        assert!(text.contains("activity"));
        assert!(text.contains("API ledger event"));
        assert!(!text.contains("slot 0"));
    }
}
