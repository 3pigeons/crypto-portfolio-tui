//! Monad MIP-16 history is bounded, address-filtered and independent of valuation.
use crypto_portfolio_tui::{
    activity::{ActivityClient, TransactionStatus},
    chains::monad::Monad,
    config::{ChainSettings, Config},
    tracker::{self, ChainAdapter},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};

const WALLET: &str = "0x00000000000000000000000000000000000000aa";
const OTHER: &str = "0x00000000000000000000000000000000000000bb";
static NEXT: AtomicU64 = AtomicU64::new(0);
fn hash(n: u64) -> String {
    format!("0x{n:064x}")
}
fn reference(n: u64) -> Value {
    json!({"number":format!("0x{n:x}"),"hash":hash(10000+n),"parentHash":if n==0 {hash(0)} else {hash(9999+n)}})
}
fn tx(block: u64, index: u32, from: &str, to: &str) -> Value {
    json!({
        "hash":hash(100000+block*100+u64::from(index)),
        "blockHash":hash(10000+block),"blockNumber":format!("0x{block:x}"),
        "transactionIndex":format!("0x{index:x}"),"from":from,"to":to,
        "input":"0x","value":"0xde0b6b3a7640000","gas":"0x7530","gasUsed":"0x5208",
        "effectiveGasPrice":"0x3b9aca00","status":"0x1","contractAddress":null
    })
}
fn page(from: u64, to: u64, cursor: u64, rows: Vec<Value>) -> Value {
    let mut blocks = std::collections::BTreeMap::new();
    for row in &rows {
        let number = u64::from_str_radix(
            row["blockNumber"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
            16,
        )
        .unwrap();
        blocks.insert(number,json!({"number":row["blockNumber"],"hash":row["blockHash"],"timestamp":format!("0x{:x}",1600000000+number)}));
    }
    json!({"fromBlock":reference(from),"toBlock":reference(to),"cursorBlock":reference(cursor),
        "data":{"transactions":rows,"blocks":blocks.into_values().collect::<Vec<_>>()}})
}
fn config(url: &str) -> Config {
    toml::from_str(&format!(
        r#"[[wallets]]
label="Monad"
address="{WALLET}"
chains = ["monad"]


[chains.monad]
rpc_url="{url}"
"#
    ))
    .unwrap()
}
fn reader(cfg: &Config) -> Monad {
    let ChainSettings::Monad(c) = &cfg.chains["monad"] else {
        panic!()
    };
    Monad::new(c.clone(), cfg.tokens.clone()).unwrap()
}
#[derive(Default)]
struct State {
    pages: VecDeque<Value>,
    chain_id: Option<&'static str>,
    calls: Vec<Value>,
}
struct Fixture {
    server: MockServer,
    state: Arc<Mutex<State>>,
}
impl Fixture {
    async fn new(pages: Vec<Value>) -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(Mutex::new(State {
            pages: pages.into(),
            ..Default::default()
        }));
        let shared = state.clone();
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                let body: Value = request.body_json().unwrap();
                let mut s = shared.lock().unwrap();
                s.calls.push(body.clone());
                let result = match body["method"].as_str().unwrap() {
                    "eth_chainId" => json!(s.chain_id.unwrap_or("0x8f")),
                    "eth_queryTransactions" => {
                        s.pages.pop_front().expect("Unexpected history page")
                    }
                    _ => panic!("Unexpected RPC: {}", body["method"]),
                };
                let response = if result.get("error").is_some() {
                    json!({"jsonrpc":"2.0","id":1,"error":result["error"]})
                } else {
                    json!({"jsonrpc":"2.0","id":1,"result":result})
                };
                ResponseTemplate::new(200).set_body_json(response)
            })
            .mount(&server)
            .await;
        Self { server, state }
    }
    fn config(&self) -> Config {
        config(&self.server.uri())
    }
    fn queries(&self) -> Vec<Value> {
        self.state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|v| v["method"] == "eth_queryTransactions")
            .map(|v| v["params"][0].clone())
            .collect()
    }
}
#[tokio::test]
async fn joined_queries_merge_self_transfers_and_whole_block_overshoot_in_execution_order() {
    let f = Fixture::new(vec![
        page(
            100,
            0,
            98,
            vec![
                tx(98, 0, WALLET, OTHER),
                tx(98, 1, WALLET, WALLET),
                tx(98, 2, WALLET, OTHER),
            ],
        ),
        page(
            100,
            98,
            98,
            vec![tx(98, 1, WALLET, WALLET), tx(99, 0, OTHER, WALLET)],
        ),
    ])
    .await;
    let r = reader(&f.config());
    assert!(
        f.state.lock().unwrap().calls.is_empty(),
        "No startup activity requests"
    );
    let rows = r.recent_transactions(WALLET, 2).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].summary, "Received 1 MON");
    assert_eq!(rows[1].slot, Some(98));
    assert_eq!(rows[1].block_offset, Some(2));
    let received = rows[0].details.as_ref().unwrap();
    assert_eq!(
        received.fee.as_deref(),
        Some("0.00003 MON (paid by sender)")
    );
    assert_eq!(received.wallet_signed, Some(false));
    assert!(received.programs.is_empty());
    assert!(received.balance_changes.is_empty());
    assert_eq!(
        rows[1].details.as_ref().unwrap().fee.as_deref(),
        Some("0.00003 MON"),
        "Monad charges gas limit 30000, not gasUsed 21000"
    );
    let queries = f.queries();
    assert_eq!(queries.len(), 2);
    assert_eq!(queries[0]["fromBlock"], "finalized");
    assert_eq!(queries[0]["filter"], json!({"from":WALLET}));
    assert_eq!(queries[1]["filter"], json!({"to":WALLET}));
    assert_eq!(queries[1]["fromBlock"], "0x64");
    assert_eq!(
        queries[1]["toBlock"], "0x62",
        "N outgoing candidates bound incoming search"
    );
    assert_eq!(queries[0]["target"], "0x2");
    assert_eq!(queries[0]["order"], "desc");
    assert!(
        queries[0]["fields"]["blocks"]
            .as_array()
            .unwrap()
            .contains(&json!("timestamp"))
    );
    assert_eq!(
        f.state.lock().unwrap().calls.len(),
        3,
        "Only chain check + two joined queries"
    );
}
#[tokio::test]
async fn self_transfer_is_one_row_and_same_endpoint_identity_check_is_cached() {
    let self_tx = tx(99, 1, WALLET, WALLET);
    let f = Fixture::new(vec![
        page(100, 0, 99, vec![self_tx.clone()]),
        page(100, 99, 99, vec![self_tx]),
    ])
    .await;
    let r = reader(&f.config());
    let rows = r.recent_transactions(WALLET, 1).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].summary, "Self transfer 1 MON");
    f.state
        .lock()
        .unwrap()
        .pages
        .extend([page(100, 0, 0, vec![]), page(100, 0, 0, vec![])]);
    assert!(r.recent_transactions(WALLET, 10).await.unwrap().is_empty());
    assert_eq!(
        f.state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c["method"] == "eth_chainId")
            .count(),
        1
    );
}
#[tokio::test]
async fn empty_budget_page_continues_at_cursor_parent_and_search_stops_when_newest_n_proven() {
    let f = Fixture::new(vec![
        page(100, 0, 90, vec![tx(90, 0, WALLET, OTHER)]),
        page(100, 90, 95, vec![]),
        page(94, 90, 90, vec![tx(91, 0, OTHER, WALLET)]),
    ])
    .await;
    let rows = reader(&f.config())
        .recent_transactions(WALLET, 1)
        .await
        .unwrap();
    assert_eq!(rows[0].slot, Some(91));
    let queries = f.queries();
    assert_eq!(queries.len(), 3);
    assert_eq!(queries[2]["fromBlock"], "0x5e");
    assert_eq!(queries[2]["toBlock"], "0x5a");
    assert_eq!(queries[2]["filter"], json!({"to":WALLET}));
}
#[tokio::test]
async fn short_pages_do_not_claim_exhaustion_before_both_cursors_reach_the_boundary() {
    let f = Fixture::new(vec![
        page(100, 0, 90, vec![]),
        page(100, 0, 95, vec![]),
        page(94, 0, 0, vec![tx(50, 0, OTHER, WALLET)]),
        page(89, 0, 0, vec![tx(20, 0, WALLET, OTHER)]),
    ])
    .await;
    let rows = reader(&f.config())
        .recent_transactions(WALLET, 10)
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].slot, Some(50));
    assert_eq!(f.queries().len(), 4);
}
#[tokio::test]
async fn bounded_search_failure_retains_the_last_complete_cache_and_capture_time() {
    let f = Fixture::new(vec![
        page(100, 0, 0, vec![tx(90, 0, WALLET, OTHER)]),
        page(100, 0, 0, vec![]),
    ])
    .await;
    let mut cfg = f.config();
    let ChainSettings::Monad(c) = cfg.chains.get_mut("monad").unwrap() else {
        panic!()
    };
    c.activity.max_pages = 2;
    let cache = std::env::temp_dir().join(format!(
        "monad-activity-{}-{}.json",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let client =
        ActivityClient::new(&cfg, &tracker::adapters(&cfg).unwrap(), cache.clone()).unwrap();
    let data = client.refresh(client.cached()).await;
    let key = format!("monad/{WALLET}");
    assert!(data.wallets[&key].error.is_none());
    assert_eq!(data.wallets[&key].transactions.len(), 1);
    let fetched = data.wallets[&key].fetched_at;
    f.state
        .lock()
        .unwrap()
        .pages
        .extend([page(100, 0, 95, vec![]), page(100, 0, 96, vec![])]);
    let failed = client.refresh(data).await;
    assert_eq!(failed.wallets[&key].transactions.len(), 1);
    assert_eq!(failed.wallets[&key].fetched_at, fetched);
    assert!(
        failed.wallets[&key]
            .error
            .as_deref()
            .unwrap()
            .contains("page limit")
    );
    assert_eq!(client.cached().wallets[&key].transactions.len(), 1);
    std::fs::remove_file(cache).unwrap();
}
#[tokio::test]
async fn malformed_filters_receipts_block_relations_and_reorgs_are_rejected() {
    for kind in 0..9 {
        let mut first = page(100, 0, 99, vec![tx(99, 0, WALLET, OTHER)]);
        let mut second = page(100, 99, 99, vec![]);
        match kind {
            0 => first["data"]["transactions"][0]["from"] = json!(OTHER),
            1 => {
                first["data"]["transactions"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("status");
            }
            2 => {
                first["data"]["transactions"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("to");
            }
            3 => first["data"]["blocks"][0]["hash"] = json!(hash(1234)),
            4 => first["cursorBlock"] = reference(101),
            5 => first["data"]["blocks"] = json!([]),
            6 => second["fromBlock"]["hash"] = json!(hash(555)),
            7 => first["data"]["transactions"][0]["gas"] = json!("invalid"),
            _ => first["data"]["transactions"][0]["status"] = json!("0x2"),
        }
        let f = Fixture::new(vec![first, second]).await;
        assert!(
            reader(&f.config())
                .recent_transactions(WALLET, 1)
                .await
                .is_err(),
            "kind {kind}"
        );
    }
}
#[tokio::test]
async fn cursor_parent_must_match_the_next_page_start_hash() {
    let first = page(100, 0, 90, vec![tx(90, 0, WALLET, OTHER)]);
    let mut incoming = page(100, 90, 95, vec![]);
    incoming["cursorBlock"]["parentHash"] = json!(hash(777));
    let next = page(94, 90, 90, vec![]);
    let f = Fixture::new(vec![first, incoming, next]).await;
    let error = reader(&f.config())
        .recent_transactions(WALLET, 1)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("page boundary"));
}
#[tokio::test]
async fn execution_details_preserve_exact_value_and_never_call_reverted_value_a_transfer() {
    let mut failed = tx(99, 0, WALLET, OTHER);
    failed["value"] = json!("0x1");
    failed["status"] = json!("0x0");
    let mut call = tx(98, 0, WALLET, OTHER);
    call["input"] = json!("0x095ea7b300");
    let f = Fixture::new(vec![
        page(100, 0, 0, vec![failed, call]),
        page(100, 0, 0, vec![]),
    ])
    .await;
    let rows = reader(&f.config())
        .recent_transactions(WALLET, 10)
        .await
        .unwrap();
    assert_eq!(rows[0].status, TransactionStatus::Failed);
    assert_eq!(
        rows[0].summary,
        "Attempted MON transfer (0.000000000000000001)"
    );
    assert!(rows[0].details.as_ref().unwrap().error.is_some());
    assert_eq!(rows[1].summary, "Call approve");
    assert_eq!(rows[1].details.as_ref().unwrap().programs, vec![OTHER]);
    assert!(
        rows.iter()
            .all(|t| t.details.as_ref().unwrap().balance_changes.is_empty())
    );
}
#[tokio::test]
async fn optional_query_rpc_uses_its_own_chain_check_without_bootstrapping_a_registry() {
    let query = Fixture::new(vec![page(100, 0, 0, vec![]), page(100, 0, 0, vec![])]).await;
    let normal = Fixture::new(vec![]).await;
    let mut cfg = normal.config();
    let ChainSettings::Monad(c) = cfg.chains.get_mut("monad").unwrap() else {
        panic!()
    };
    c.activity.rpc_url = Some(query.server.uri());
    assert!(
        reader(&cfg)
            .recent_transactions(WALLET, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(normal.state.lock().unwrap().calls.is_empty());
    assert_eq!(query.state.lock().unwrap().calls.len(), 3);
}
#[tokio::test]
async fn unsupported_method_and_budget_errors_are_explicit_credential_safe_and_not_retried() {
    for code in [-32601, -32005] {
        let f = Fixture::new(vec![
            json!({"error":{"code":code,"message":"https://secret.example/?key=hidden"}}),
        ])
        .await;
        let error = reader(&f.config())
            .recent_transactions(WALLET, 10)
            .await
            .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("query-enabled RPC"));
        assert!(message.contains(&code.to_string()));
        assert!(!message.contains("secret.example"));
        assert!(!message.contains("hidden"));
        assert_eq!(f.queries().len(), 1);
    }
}
#[tokio::test]
async fn wrong_network_prevents_query_and_history_options_are_validated() {
    let f = Fixture::new(vec![]).await;
    f.state.lock().unwrap().chain_id = Some("0x1");
    assert!(
        reader(&f.config())
            .recent_transactions(WALLET, 10)
            .await
            .unwrap_err()
            .to_string()
            .contains("chain ID 1")
    );
    assert!(f.queries().is_empty());
    for (url, pages, seconds) in [(Some("file:///wrong"), 8, 30), (None, 1, 30), (None, 8, 4)] {
        let mut cfg = f.config();
        let ChainSettings::Monad(c) = cfg.chains.get_mut("monad").unwrap() else {
            panic!()
        };
        c.activity.rpc_url = url.map(str::to_owned);
        c.activity.max_pages = pages;
        c.activity.timeout_seconds = seconds;
        assert!(cfg.validate().is_err());
    }
}

#[tokio::test]
async fn native_value_formatting_preserves_zero_and_the_full_uint256_range() {
    let mut zero = tx(99, 0, WALLET, OTHER);
    zero["value"] = json!("0x0");
    let mut max = tx(98, 0, WALLET, OTHER);
    max["value"] = json!(format!("0x{}", "f".repeat(64)));
    let f = Fixture::new(vec![
        page(100, 0, 0, vec![zero, max]),
        page(100, 0, 0, vec![]),
    ])
    .await;
    let rows = reader(&f.config())
        .recent_transactions(WALLET, 10)
        .await
        .unwrap();
    assert_eq!(rows[0].summary, "Sent 0 MON");
    assert_eq!(
        rows[1].summary,
        "Sent 115792089237316195423570985008687907853269984665640564039457.584007913129639935 MON"
    );
}

#[tokio::test]
async fn compact_history_shows_monad_call_summaries_and_block_details_alongside_the_graph() {
    use crypto_portfolio_tui::{
        activity::{ActivityData, WalletActivity},
        model::Portfolio,
        ui::{self, View, historical::HistoricalFocus},
    };
    use ratatui::{Terminal, backend::TestBackend};
    let mut call = tx(99, 0, WALLET, OTHER);
    call["input"] = json!("0x095ea7b3");
    let f = Fixture::new(vec![page(100, 0, 0, vec![call]), page(100, 0, 0, vec![])]).await;
    let rows = reader(&f.config())
        .recent_transactions(WALLET, 10)
        .await
        .unwrap();
    let wallet = WalletActivity {
        chain: "monad".into(),
        wallet: WALLET.into(),
        label: "Monad".into(),
        transactions: rows,
        ..Default::default()
    };
    let mut view = View::default();
    view.historical.enabled = true;
    view.historical.focus = HistoricalFocus::Activity;
    view.activity.available = true;
    view.activity.loaded = true;
    view.activity.limit = 10;
    view.activity.data = ActivityData {
        wallets: std::collections::BTreeMap::from([(wallet.key(), wallet)]),
        ..Default::default()
    };
    view.activity.move_selection(false, 0);
    for (width, height) in [(160, 44), (70, 30)] {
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
        assert!(text.contains("monad/0x0000"));
        assert!(text.contains("Call approve"));
        assert!(text.contains("block 99"));
        assert!(!text.contains("slot 99"));
        assert!(
            text.contains("priced net worth"),
            "History graph remains visible"
        );
    }
    assert_eq!(
        f.queries().len(),
        2,
        "Rendering supplied details makes no per-row request"
    );
}
