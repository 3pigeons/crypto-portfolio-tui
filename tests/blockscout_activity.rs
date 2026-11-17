//! Ethereum explorer history; no RPC or protocol bootstrap needed.
use crypto_portfolio_tui::{
    activity::{ActivityClient, TransactionStatus},
    config::{BlockscoutConfig, Config},
    model::Portfolio,
    tracker,
    ui::{self, View, historical::HistoricalFocus},
};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};
const WALLET: &str = "0x00000000000000000000000000000000000000aa";
const OTHER: &str = "0x00000000000000000000000000000000000000bb";
const CHAINS: &[&str] = &[
    "ethereum",
    "arbitrum",
    "base",
    "robinhood",
    "bsc",
    "avalanche",
];
static NEXT: AtomicU64 = AtomicU64::new(0);
fn hash(n: u64) -> String {
    format!("0x{n:064x}")
}
fn tx(n: u64, from: &str, to: &str) -> Value {
    json!({"hash":hash(n),"block_number":n,"position":1,"timestamp":format!("2026-11-01T00:00:{:02}.000000Z",n%60),
        "from":{"hash":from,"is_contract":false},"to":{"hash":to,"is_contract":false},"raw_input":"0x",
        "value":"1000000000000000000","status":"ok","result":"success","fee":{"type":"actual","value":"30000000000000"},
        "gas_used":"21000","gas_price":"1000000000","revert_reason":null,"created_contract":null})
}
fn page(rows: Vec<Value>, next: Value) -> Value {
    json!({"items":rows,"next_page_params":next})
}
struct Cache(PathBuf);
impl Cache {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "blockscout-activity-{}-{}.json",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }
}
impl Drop for Cache {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
struct Fixture {
    server: MockServer,
    pages: Arc<Mutex<BTreeMap<String, VecDeque<ResponseTemplate>>>>,
}
impl Fixture {
    async fn new() -> Self {
        let server = MockServer::start().await;
        let pages: Arc<Mutex<BTreeMap<String, VecDeque<ResponseTemplate>>>> = Arc::default();
        let shared = pages.clone();
        Mock::given(method("GET"))
            .respond_with(move |request: &Request| {
                let path = request.url.path().to_owned();
                shared
                    .lock()
                    .unwrap()
                    .get_mut(&path)
                    .unwrap_or_else(|| panic!("Unexpected GET {path}"))
                    .pop_front()
                    .unwrap_or_else(|| panic!("No remaining response for {path}"))
            })
            .mount(&server)
            .await;
        Self { server, pages }
    }
    fn list_path(chain: &str) -> String {
        format!("/{chain}/api/v2/addresses/{WALLET}/transactions")
    }
    fn respond(&self, chain: &str, body: Value) {
        self.response(
            &Self::list_path(chain),
            ResponseTemplate::new(200).set_body_json(body),
        );
    }
    fn response(&self, path: &str, response: ResponseTemplate) {
        self.pages
            .lock()
            .unwrap()
            .entry(path.into())
            .or_default()
            .push_back(response);
    }
    fn config(&self, chains: &[&str]) -> Config {
        let mut text = String::new();
        for chain in chains {
            text.push_str(&format!("[[wallets]]\nlabel=\"{chain}\"\naddress=\"{WALLET}\"\nchains = [\"{chain}\"]\n\n[chains.{chain}]\nrpc_url=\"{0}/rpc\"\n",self.server.uri()));
        }
        let mut config: Config = toml::from_str(&text).unwrap();
        // These fixtures exercise only the Ethereum explorer reader.
        config.activity.glacier.enabled = false;
        config.activity.binplorer.enabled = false;
        for chain in chains.iter().filter(|chain| **chain == "ethereum") {
            config.activity.blockscout.insert(
                (*chain).into(),
                BlockscoutConfig {
                    api_url: Some(format!("{}/{chain}/api/v2", self.server.uri())),
                    api_key_env: None,
                    ..Default::default()
                },
            );
        }
        config
    }
    fn client(&self, chains: &[&str], cache: &Cache) -> ActivityClient {
        let config = self.config(chains);
        ActivityClient::new(
            &config,
            &tracker::adapters(&config).unwrap(),
            cache.0.clone(),
        )
        .unwrap()
    }
}
#[tokio::test]
async fn only_ethereum_gets_an_explorer_reader_and_other_evm_wallets_make_no_calls() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    for chain in CHAINS {
        f.respond(
            chain,
            page(
                (1..=15).rev().map(|n| tx(n, WALLET, OTHER)).collect(),
                json!({"block_number":1,"index":1}),
            ),
        );
    }
    let client = f.client(CHAINS, &cache);
    assert!(
        f.server.received_requests().await.unwrap().is_empty(),
        "No startup activity calls"
    );
    let data = client.refresh(client.cached()).await;
    assert_eq!(data.wallets.len(), 1);
    for wallet in data.wallets.values() {
        assert!(wallet.error.is_none(), "{:?}", wallet.error);
        assert_eq!(wallet.transactions.len(), 10);
        assert_eq!(wallet.transactions[0].slot, Some(15));
        assert_eq!(wallet.chain, "ethereum");
        let symbol = "ETH";
        assert_eq!(wallet.transactions[0].summary, format!("Sent 1 {symbol}"));
        let d = wallet.transactions[0].details.as_ref().unwrap();
        assert_eq!(
            d.fee,
            Some(format!("0.00003 {symbol}")),
            "Use actual total, not gasUsed × gasPrice"
        );
        assert_eq!(d.wallet_signed, Some(true));
        assert!(d.balance_changes.is_empty());
    }
    let requests = f.server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    for req in requests {
        assert_eq!(req.method.as_str(), "GET");
        assert!(req.url.path().ends_with("/transactions"));
        assert_eq!(
            req.url
                .query_pairs()
                .collect::<BTreeMap<_, _>>()
                .get("sort")
                .map(|s| s.as_ref()),
            Some("block_number")
        );
        assert_eq!(
            req.url
                .query_pairs()
                .collect::<BTreeMap<_, _>>()
                .get("order")
                .map(|s| s.as_ref()),
            Some("desc")
        );
        assert!(
            !req.url.query_pairs().any(|(k, _)| k == "filter"),
            "One query includes both directions"
        );
    }
    assert_eq!(client.cached().wallets.len(), 1);
}
#[tokio::test]
async fn incoming_failed_and_contract_calls_have_honest_details_and_pending_entries_are_skipped() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut pending = tx(20, WALLET, OTHER);
    pending["block_number"] = Value::Null;
    pending["timestamp"] = Value::Null;
    pending["status"] = Value::Null;
    let mut failed = tx(9, WALLET, OTHER);
    failed["status"] = json!("error");
    failed["revert_reason"] = json!("execution reverted");
    failed["value"] = json!("1");
    let mut call = tx(8, WALLET, OTHER);
    call["raw_input"] = json!("0x095ea7b300");
    call["method"] = json!("approve");
    let mut estimate = tx(7, OTHER, WALLET);
    estimate["fee"]["type"] = json!("maximum");
    estimate["timestamp"] = Value::Null;
    f.respond(
        "ethereum",
        page(
            vec![pending, tx(10, OTHER, WALLET), failed, call, estimate],
            Value::Null,
        ),
    );
    let data = f
        .client(&["ethereum"], &cache)
        .refresh(Default::default())
        .await;
    let rows = &data.wallets[&format!("ethereum/{WALLET}")].transactions;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].summary, "Received 1 ETH");
    assert_eq!(
        rows[0].details.as_ref().unwrap().fee.as_deref(),
        Some("0.00003 ETH (paid by sender)")
    );
    assert_eq!(rows[0].details.as_ref().unwrap().wallet_signed, Some(false));
    assert_eq!(rows[1].status, TransactionStatus::Failed);
    assert_eq!(
        rows[1].summary,
        "Requested 0.000000000000000001 ETH transfer"
    );
    assert_eq!(rows[2].summary, "Call approve");
    assert_eq!(rows[2].details.as_ref().unwrap().programs, vec![OTHER]);
    assert!(rows[3].at.is_none());
    assert!(rows[3].details.as_ref().unwrap().fee.is_none());
}
#[tokio::test]
async fn cursor_pages_are_followed_including_empty_pages_and_duplicate_boundaries() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut cfg = f.config(&["ethereum"]);
    cfg.activity.transactions_per_wallet = 3;
    f.respond(
        "ethereum",
        page(
            vec![tx(10, WALLET, OTHER)],
            json!({"block_number":10,"index":1,"items_count":1}),
        ),
    );
    f.respond(
        "ethereum",
        page(vec![], json!({"block_number":9,"index":1,"items_count":1})),
    );
    f.respond(
        "ethereum",
        page(
            vec![
                tx(10, WALLET, OTHER),
                tx(8, OTHER, WALLET),
                tx(7, WALLET, OTHER),
            ],
            Value::Null,
        ),
    );
    let client =
        ActivityClient::new(&cfg, &tracker::adapters(&cfg).unwrap(), cache.0.clone()).unwrap();
    let data = client.refresh(client.cached()).await;
    let w = &data.wallets[&format!("ethereum/{WALLET}")];
    assert!(w.error.is_none(), "{:?}", w.error);
    assert_eq!(w.transactions.len(), 3);
    let reqs = f.server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 3);
    assert!(
        reqs[1]
            .url
            .query_pairs()
            .any(|(k, v)| k == "block_number" && v == "10")
    );
    assert!(
        reqs[2]
            .url
            .query_pairs()
            .any(|(k, v)| k == "block_number" && v == "9")
    );
}
#[tokio::test]
async fn failed_or_incomplete_lists_retain_the_previous_entries_and_fetch_time() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut cfg = f.config(&["ethereum"]);
    cfg.activity
        .blockscout
        .get_mut("ethereum")
        .unwrap()
        .max_pages = 1;
    let client =
        ActivityClient::new(&cfg, &tracker::adapters(&cfg).unwrap(), cache.0.clone()).unwrap();
    f.respond("ethereum", page(vec![tx(10, WALLET, OTHER)], Value::Null));
    let mut data = client.refresh(client.cached()).await;
    let key = format!("ethereum/{WALLET}");
    let fetched = data.wallets[&key].fetched_at;
    for bad in [
        json!({"message":"https://secret.example/?apikey=hidden"}),
        page(vec![], json!({"block_number":1,"index":1})),
        json!({"items":[]}),
    ] {
        f.respond("ethereum", bad);
        data = client.refresh(data).await;
        let w = &data.wallets[&key];
        assert_eq!(w.transactions.len(), 1);
        assert_eq!(w.fetched_at, fetched);
        let e = w.error.as_ref().unwrap();
        assert!(!e.contains("secret.example"));
        assert!(!e.contains("hidden"));
    }
    f.response(
        &Fixture::list_path("ethereum"),
        ResponseTemplate::new(403).set_body_string("https://secret.example/?key=hidden"),
    );
    data = client.refresh(data).await;
    let w = &data.wallets[&key];
    assert_eq!(w.fetched_at, fetched);
    assert_eq!(w.transactions.len(), 1);
    assert!(w.error.as_ref().unwrap().contains("403"));
    assert!(!w.error.as_ref().unwrap().contains("hidden"));
}
#[tokio::test]
async fn wrong_wallet_malformed_records_order_and_pagination_attacks_are_rejected() {
    for kind in 0..10 {
        let f = Fixture::new().await;
        let cache = Cache::new();
        let mut row = tx(10, WALLET, OTHER);
        let mut body = page(vec![row.clone()], Value::Null);
        match kind {
            0 => body["items"][0]["from"]["hash"] = json!(OTHER),
            1 => {
                body["items"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("block_number");
            }
            2 => body["items"][0]["timestamp"] = json!("bad"),
            3 => body["items"][0]["status"] = json!("success"),
            4 => body["items"][0]["fee"]["value"] = json!("-1"),
            5 => body["items"][0]["raw_input"] = json!("not hex"),
            6 => {
                body = page(vec![], json!({"apikey":"stolen"}));
            }
            7 => {
                body = page(
                    vec![tx(9, WALLET, OTHER), tx(10, WALLET, OTHER)],
                    Value::Null,
                )
            }
            8 => {
                row["status"] = json!("error");
                body = page(vec![tx(10, WALLET, OTHER), row], Value::Null);
            }
            _ => body["items"][0]["hash"] = json!(hash(0)),
        }
        f.respond("ethereum", body);
        let data = f
            .client(&["ethereum"], &cache)
            .refresh(Default::default())
            .await;
        let w = &data.wallets[&format!("ethereum/{WALLET}")];
        assert!(w.error.is_some(), "case {kind}");
        assert!(w.transactions.is_empty());
    }
}
#[tokio::test]
async fn repeated_pagination_is_an_error_instead_of_a_false_complete_list() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let p = page(vec![], json!({"block_number":10,"index":1}));
    f.respond("ethereum", p.clone());
    f.respond("ethereum", p);
    let data = f
        .client(&["ethereum"], &cache)
        .refresh(Default::default())
        .await;
    assert!(
        data.wallets[&format!("ethereum/{WALLET}")]
            .error
            .as_ref()
            .unwrap()
            .contains("did not advance")
    );
    assert_eq!(f.server.received_requests().await.unwrap().len(), 2);
}
#[tokio::test]
async fn supplied_transaction_details_render_as_blocks_and_missing_legacy_details_have_a_checked_fallback()
 {
    let f = Fixture::new().await;
    let cache = Cache::new();
    f.respond("ethereum", page(vec![tx(10, WALLET, OTHER)], Value::Null));
    let client = f.client(&["ethereum"], &cache);
    let data = client.refresh(client.cached()).await;
    let mut view = View::default();
    view.historical.enabled = true;
    view.historical.focus = HistoricalFocus::Activity;
    view.activity.available = true;
    view.activity.loaded = true;
    view.activity.limit = 10;
    view.activity.data = data;
    view.activity.move_selection(false, 0);
    let mut terminal = Terminal::new(TestBackend::new(160, 44)).unwrap();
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
    assert!(text.contains("block 10"));
    assert!(!text.contains("slot 10"));
    assert_eq!(
        f.server.received_requests().await.unwrap().len(),
        1,
        "Rendering preloaded details makes no calls"
    );
    let path = format!("/ethereum/api/v2/transactions/{}", hash(10));
    f.response(
        &path,
        ResponseTemplate::new(200).set_body_json(tx(10, WALLET, OTHER)),
    );
    assert_eq!(
        client
            .details(&format!("ethereum/{WALLET}"), &hash(10))
            .await
            .unwrap()
            .slot,
        Some(10)
    );
    f.response(
        &path,
        ResponseTemplate::new(200).set_body_json(tx(11, WALLET, OTHER)),
    );
    assert!(
        client
            .details(&format!("ethereum/{WALLET}"), &hash(10))
            .await
            .is_err()
    );
}
#[tokio::test]
async fn disabled_ethereum_and_other_evm_chains_make_no_requests_or_errors() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut cfg = f.config(CHAINS);
    cfg.activity.blockscout.get_mut("ethereum").unwrap().enabled = false;
    let client =
        ActivityClient::new(&cfg, &tracker::adapters(&cfg).unwrap(), cache.0.clone()).unwrap();
    let data = client.refresh(client.cached()).await;
    assert!(data.wallets.is_empty());
    assert!(f.server.received_requests().await.unwrap().is_empty());
}
#[tokio::test]
async fn removed_evm_chains_are_dropped_from_cached_activity() {
    use crypto_portfolio_tui::activity::{ActivityData, WalletActivity};
    let f = Fixture::new().await;
    let cache = Cache::new();
    let data = ActivityData {
        wallets: CHAINS
            .iter()
            .map(|chain| {
                let wallet = WalletActivity {
                    chain: (*chain).into(),
                    wallet: WALLET.into(),
                    error: Some("Old access error".into()),
                    ..Default::default()
                };
                (wallet.key(), wallet)
            })
            .collect(),
        ..Default::default()
    };
    std::fs::write(
        &cache.0,
        serde_json::to_vec(&json!({"schema_version":1,"data":data})).unwrap(),
    )
    .unwrap();
    let client = f.client(CHAINS, &cache);
    let cached = client.cached();
    assert_eq!(cached.wallets.len(), 1);
    assert!(cached.wallets.contains_key(&format!("ethereum/{WALLET}")));
    f.respond("ethereum", page(vec![tx(10, WALLET, OTHER)], Value::Null));
    let refreshed = client.refresh(cached).await;
    assert_eq!(refreshed.wallets.len(), 1);
    assert!(
        refreshed
            .wallets
            .values()
            .all(|wallet| wallet.error.is_none())
    );
    assert_eq!(client.cached().wallets.len(), 1);
}
#[test]
fn explorer_configuration_rejects_typos_invalid_limits_and_embedded_credentials() {
    let base = format!(
        "[[wallets]]\nlabel=\"test\"\naddress=\"{WALLET}\"\nchains = [\"ethereum\"]\n\n[chains.ethereum]\nrpc_url=\"http://localhost\"\n"
    );
    for settings in [
        "[activity.blockscout.eth]\n",
        "[activity.blockscout.base]\n",
        "[activity.blockscout.arbitrum]\n",
        "[activity.blockscout.robinhood]\n",
        "[activity.blockscout.monad]\n",
        "[activity.blockscout.ethereum]\nmax_pages=0\n",
        "[activity.blockscout.ethereum]\ntimeout_seconds=1\n",
        "[activity.blockscout.ethereum]\napi_url=\"file:///wrong\"\n",
        "[activity.blockscout.ethereum]\napi_url=\"https://example.com/api/v2?apikey=secret\"\n",
    ] {
        let cfg: Config = toml::from_str(&(base.clone() + settings)).unwrap();
        assert!(cfg.validate().is_err(), "{settings}");
    }
}

#[tokio::test]
async fn ethereum_history_and_detail_requests_share_one_queue() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    for path in [
        Fixture::list_path("ethereum"),
        format!("/ethereum/api/v2/transactions/{}", hash(20)),
    ] {
        let body = if path.contains("/addresses/") {
            page(vec![tx(10, WALLET, OTHER)], Value::Null)
        } else {
            tx(20, WALLET, OTHER)
        };
        f.response(
            &path,
            ResponseTemplate::new(200)
                .set_body_json(body)
                .set_delay(std::time::Duration::from_millis(150)),
        );
    }
    let client = f.client(&["ethereum"], &cache);
    let started = std::time::Instant::now();
    let key = format!("ethereum/{WALLET}");
    let signature = hash(20);
    let (data, details) = tokio::join!(
        client.refresh(client.cached()),
        client.details(&key, &signature)
    );
    assert!(data.wallets.values().all(|w| w.error.is_none()));
    assert!(details.is_ok());
    assert!(started.elapsed() >= std::time::Duration::from_millis(280));
}

#[tokio::test]
async fn authentication_uses_a_sensitive_bearer_header_without_query_or_cache_secrets() {
    // A child process isolates the environment from concurrent Rust tests.
    const MARKER: &str = "PORTFOLIO_BLOCKSCOUT_AUTH_TEST_CHILD";
    const KEY_NAME: &str = "PORTFOLIO_BLOCKSCOUT_TEST_API_KEY";
    const TEST_KEY: &str = "fixture-api-key-never-store";
    if std::env::var_os(MARKER).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "authentication_uses_a_sensitive_bearer_header_without_query_or_cache_secrets",
                "--nocapture",
            ])
            .env(MARKER, "1")
            .env(KEY_NAME, TEST_KEY)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut cfg = f.config(&["ethereum"]);
    cfg.activity
        .blockscout
        .get_mut("ethereum")
        .unwrap()
        .api_key_env = Some(KEY_NAME.into());
    f.respond("ethereum", page(vec![tx(10, WALLET, OTHER)], Value::Null));
    let client =
        ActivityClient::new(&cfg, &tracker::adapters(&cfg).unwrap(), cache.0.clone()).unwrap();
    let data = client.refresh(client.cached()).await;
    assert!(data.wallets.values().all(|w| w.error.is_none()));
    let reqs = f.server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0].headers.get("authorization").unwrap(),
        &format!("Bearer {TEST_KEY}")
    );
    assert!(!reqs[0].url.as_str().contains(TEST_KEY));
    assert!(
        !std::fs::read_to_string(&cache.0)
            .unwrap()
            .contains(TEST_KEY)
    );
    assert!(!format!("{cfg:?}").contains(TEST_KEY));
}
