//! BSC lists are cheap indexed metadata; Enter enriches a selected transaction.
use crypto_portfolio_tui::{
    activity::{ActivityClient, ActivityData, ActivityUpdate, Transaction, TransactionStatus},
    config::{ChainSettings, Config, Wallet},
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
static NEXT: AtomicU64 = AtomicU64::new(0);
fn hash(n: u64) -> String {
    format!("0x{n:064x}")
}
fn row(n: u64, from: &str, to: &str) -> Value {
    json!({"hash":hash(n),"timestamp":1700000000+n,"from":from,"to":to,"rawValue":"1000000000000000000",
        "value":999999.0,"usdPrice":123456.0,"usdValue":999999999.0,"success":true})
}
fn full(n: u64, from: &str, to: &str) -> Value {
    let mut value = row(n, from, to);
    value["blockNumber"] = json!(1000 + n);
    value["transactionIndex"] = json!(2);
    value["input"] = json!("0x095ea7b3");
    value["gasPrice"] = json!("2000000000");
    value["gasUsed"] = json!(30000);
    value
}
struct Cache(PathBuf);
impl Cache {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "binplorer-activity-{}-{}.json",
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
    responses: Arc<Mutex<BTreeMap<String, VecDeque<ResponseTemplate>>>>,
}
impl Fixture {
    async fn new() -> Self {
        let server = MockServer::start().await;
        let responses: Arc<Mutex<BTreeMap<String, VecDeque<ResponseTemplate>>>> = Arc::default();
        let shared = responses.clone();
        Mock::given(method("GET"))
            .respond_with(move |request: &Request| {
                shared
                    .lock()
                    .unwrap()
                    .get_mut(request.url.path())
                    .unwrap_or_else(|| panic!("Unexpected GET {}", request.url.path()))
                    .pop_front()
                    .expect("No response queued")
            })
            .mount(&server)
            .await;
        Self { server, responses }
    }
    fn respond(&self, path: &str, body: Value) {
        self.response(path, ResponseTemplate::new(200).set_body_json(body));
    }
    fn response(&self, path: &str, response: ResponseTemplate) {
        self.responses
            .lock()
            .unwrap()
            .entry(path.into())
            .or_default()
            .push_back(response);
    }
    fn list(&self, rows: Vec<Value>) {
        self.respond(&format!("/getAddressTransactions/{WALLET}"), json!(rows));
    }
    fn config(&self) -> Config {
        toml::from_str(&format!(
            r#"[[wallets]]
label="BSC"
address="{WALLET}"
chains = ["bsc"]


[chains.bsc]
rpc_url="{url}/rpc"
[activity.binplorer]
api_url="{url}"
"#,
            url = self.server.uri()
        ))
        .unwrap()
    }
    fn client(&self, cfg: &Config, cache: &Cache) -> ActivityClient {
        ActivityClient::new(cfg, &tracker::adapters(cfg).unwrap(), cache.0.clone()).unwrap()
    }
}
fn records(data: &ActivityData) -> &Vec<Transaction> {
    &data.wallets[&format!("bsc/{WALLET}")].transactions
}
#[tokio::test]
async fn one_wallet_request_gets_latest_ten_without_startup_balance_rpc_or_per_entry_reads() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let cfg = f.config();
    assert_eq!(cfg.activity.transactions_per_wallet, 10);
    f.list((1..=10).rev().map(|n| row(n, WALLET, OTHER)).collect());
    let client = f.client(&cfg, &cache);
    assert!(f.server.received_requests().await.unwrap().is_empty());
    let data = client.refresh(client.cached()).await;
    assert!(data.wallets.values().all(|w| w.error.is_none()));
    let rows = records(&data);
    assert_eq!(rows.len(), 10);
    assert_eq!(rows[0].signature, hash(10));
    assert_eq!(rows[0].summary, "Transaction · 1 BNB value");
    assert!(rows[0].slot.is_none());
    assert!(rows[0].needs_details());
    assert!(rows.iter().all(|t| t.details.as_ref().unwrap().incomplete));
    assert_eq!(
        client.cached().wallets[&format!("bsc/{WALLET}")]
            .transactions
            .len(),
        10
    );
    let reqs = f.server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    let query = reqs[0].url.query_pairs().collect::<BTreeMap<_, _>>();
    assert_eq!(query.get("apiKey").unwrap(), "freekey");
    assert_eq!(query.get("limit").unwrap(), "10");
    assert_eq!(query.get("showZeroValues").unwrap(), "true");
    assert!(!query.contains_key("timestamp"));
    assert!(
        !std::fs::read_to_string(&cache.0)
            .unwrap()
            .contains("999999999"),
        "Floating-point/USD fields are never used or retained"
    );
}
#[tokio::test]
async fn failed_zero_value_and_unknown_status_records_do_not_become_successful_transfers() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut zero = row(10, WALLET, OTHER);
    zero["rawValue"] = json!("0");
    let mut failed = row(9, WALLET, OTHER);
    failed["success"] = json!(false);
    failed["rawValue"] = json!("1");
    let mut unknown = row(8, OTHER, WALLET);
    unknown.as_object_mut().unwrap().remove("success");
    f.list(vec![zero, failed, unknown]);
    let data = f
        .client(&f.config(), &cache)
        .refresh(Default::default())
        .await;
    assert!(data.wallets.values().all(|w| w.error.is_none()));
    let rows = records(&data);
    assert_eq!(rows[0].summary, "Transaction · 0 BNB value");
    assert_eq!(rows[1].status, TransactionStatus::Failed);
    assert!(rows[1].summary.contains("0.000000000000000001"));
    assert!(rows[1].details.as_ref().unwrap().error.is_some());
    assert_eq!(rows[2].status, TransactionStatus::Unknown);
    assert_eq!(rows[2].details.as_ref().unwrap().wallet_signed, Some(false));
    assert!(
        rows.iter()
            .all(|t| t.details.as_ref().unwrap().balance_changes.is_empty())
    );
}
#[tokio::test]
async fn enter_enriches_block_method_and_details_once_and_refresh_preserves_the_completed_lookup() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let cfg = f.config();
    let client = f.client(&cfg, &cache);
    let mut value = row(10, WALLET, OTHER);
    value["rawValue"] = json!("0");
    f.list(vec![value.clone()]);
    let mut data = client.refresh(client.cached()).await;
    let stale_list = data.clone();
    let mut detail = full(10, WALLET, OTHER);
    detail["rawValue"] = json!("0");
    f.respond(&format!("/getTxInfo/{}", hash(10)), detail);
    let key = format!("bsc/{WALLET}");
    let enriched = client.details(&key, &hash(10)).await.unwrap();
    assert_eq!(enriched.slot, Some(1010));
    assert_eq!(enriched.summary, "Call approve");
    assert!(!enriched.needs_details());
    assert!(
        enriched.details.as_ref().unwrap().fee.is_none(),
        "A reported transaction gasPrice is not an effective-price receipt"
    );
    let mut view = View::default();
    view.activity.available = true;
    view.activity.data = data.clone();
    view.activity.move_selection(false, 0);
    let identity = view.activity.selected_identity();
    view.activity.apply(ActivityUpdate::Details {
        wallet_key: key.clone(),
        signature: hash(10),
        result: Ok(Box::new(enriched.clone())),
    });
    assert_eq!(view.activity.selected_identity(), identity);
    assert_eq!(view.activity.selected().unwrap().1.summary, "Call approve");
    data = view.activity.data.clone();
    f.list(vec![value]);
    let refreshed = client.refresh(data).await;
    assert!(!records(&refreshed)[0].needs_details());
    assert_eq!(records(&refreshed)[0].slot, Some(1010));
    assert_eq!(records(&refreshed)[0].summary, "Call approve");
    assert!(!records(&client.cached())[0].needs_details());
    // A list captured before the Enter result must not erase the late details.
    view.activity.apply(ActivityUpdate::Refreshed(stale_list));
    assert!(!view.activity.selected().unwrap().1.needs_details());
    assert_eq!(view.activity.selected().unwrap().1.summary, "Call approve");
    assert_eq!(f.server.received_requests().await.unwrap().len(), 3);
}
#[tokio::test]
async fn full_info_uses_actual_effective_fee_when_supplied_and_rejects_wrong_identity_scope_and_missing_fields()
 {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let client = f.client(&f.config(), &cache);
    let path = format!("/getTxInfo/{}", hash(10));
    let key = format!("bsc/{WALLET}");
    let mut actual = full(10, OTHER, WALLET);
    actual["effectiveGasPrice"] = json!("1000000000");
    f.respond(&path, actual);
    let tx = client.details(&key, &hash(10)).await.unwrap();
    assert_eq!(
        tx.details.as_ref().unwrap().fee.as_deref(),
        Some("0.00003 BNB (paid by sender)")
    );
    for kind in 0..4 {
        let mut bad = full(10, WALLET, OTHER);
        match kind {
            0 => bad["hash"] = json!(hash(11)),
            1 => bad["from"] = json!(OTHER),
            2 => bad["chainId"] = json!(1),
            _ => {
                bad.as_object_mut().unwrap().remove("blockNumber");
            }
        }
        f.respond(&path, bad);
        assert!(client.details(&key, &hash(10)).await.is_err());
    }
}
#[tokio::test]
async fn malformed_or_failed_indexer_refreshes_keep_previous_records_and_capture_time() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let client = f.client(&f.config(), &cache);
    f.list(vec![row(10, WALLET, OTHER)]);
    let mut data = client.refresh(client.cached()).await;
    let key = format!("bsc/{WALLET}");
    let fetched = data.wallets[&key].fetched_at;
    for kind in 0..7 {
        let mut bad = row(9, WALLET, OTHER);
        match kind {
            0 => bad["from"] = json!(OTHER),
            1 => bad["hash"] = json!(hash(0)),
            2 => bad["rawValue"] = json!(-1),
            3 => bad["timestamp"] = json!(0),
            4 => bad["success"] = json!("true"),
            5 => bad["input"] = json!("not hex"),
            _ => bad["chainId"] = json!(1),
        }
        f.list(vec![bad]);
        data = client.refresh(data).await;
        assert!(data.wallets[&key].error.is_some(), "case {kind}");
        assert_eq!(data.wallets[&key].fetched_at, fetched);
        assert_eq!(records(&data)[0].signature, hash(10));
    }
    f.respond(
        &format!("/getAddressTransactions/{WALLET}"),
        json!({"error":{"code":135,"message":"https://secret.example/?key=hidden"}}),
    );
    data = client.refresh(data).await;
    let error = data.wallets[&key].error.as_ref().unwrap();
    assert!(error.contains("135"));
    assert!(!error.contains("hidden"));
    assert!(!error.contains("secret.example"));
    assert_eq!(data.wallets[&key].fetched_at, fetched);
}
#[tokio::test]
async fn source_order_within_a_second_survives_selection_and_detail_enrichment() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut a = row(20, WALLET, OTHER);
    let mut b = row(10, WALLET, OTHER);
    a["timestamp"] = json!(1700000010);
    b["timestamp"] = a["timestamp"].clone();
    f.list(vec![a, b]);
    let data = f
        .client(&f.config(), &cache)
        .refresh(Default::default())
        .await;
    let mut view = View::default();
    view.activity.data = data;
    view.activity.move_selection(true, 1);
    let selected = view.activity.selected_identity();
    // Full info has the same timestamp, and a block/index unavailable in the list.
    view.activity.apply(ActivityUpdate::Details {
        wallet_key: format!("bsc/{WALLET}"),
        signature: hash(10),
        result: Ok(Box::new(Transaction {
            summary: "Call approve".into(),
            slot: Some(1010),
            block_offset: Some(2),
            details: Some(crypto_portfolio_tui::activity::TransactionDetails::default()),
            ..records(&view.activity.data)[1].clone()
        })),
    });
    assert_eq!(
        view.activity
            .rows()
            .iter()
            .map(|(_, t)| t.signature.clone())
            .collect::<Vec<_>>(),
        vec![hash(20), hash(10)]
    );
    assert_eq!(view.activity.selected_identity(), selected);
}
#[tokio::test]
async fn multiple_wallets_each_receive_their_own_ten_and_disabled_bsc_makes_no_calls() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut cfg = f.config();
    let ChainSettings::Bsc(chain) = cfg.chains.get_mut("bsc").unwrap() else {
        panic!()
    };
    chain.wallets.push(Wallet {
        label: "Other".into(),
        address: OTHER.into(),
    });
    let rows: Vec<_> = (1..=10).rev().map(|n| row(n, OTHER, WALLET)).collect();
    f.list(rows.clone());
    f.respond(&format!("/getAddressTransactions/{OTHER}"), json!(rows));
    let data = f.client(&cfg, &cache).refresh(Default::default()).await;
    assert_eq!(data.wallets.len(), 2);
    assert!(
        data.wallets
            .values()
            .all(|w| w.transactions.len() == 10 && w.error.is_none())
    );
    cfg.activity.binplorer.enabled = false;
    let disabled = f.client(&cfg, &cache);
    assert!(disabled.cached().wallets.is_empty());
    assert!(disabled.refresh(disabled.cached()).await.wallets.is_empty());
    assert_eq!(f.server.received_requests().await.unwrap().len(), 2);
}
#[tokio::test]
async fn the_public_key_limit_and_bad_order_are_explicit_instead_of_returning_a_partial_list() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut cfg = f.config();
    cfg.activity.transactions_per_wallet = 101;
    let data = f.client(&cfg, &cache).refresh(Default::default()).await;
    assert!(
        data.wallets[&format!("bsc/{WALLET}")]
            .error
            .as_ref()
            .unwrap()
            .contains("1–100")
    );
    assert!(f.server.received_requests().await.unwrap().is_empty());
    f.list(vec![row(1, WALLET, OTHER), row(2, WALLET, OTHER)]);
    cfg.activity.transactions_per_wallet = 10;
    let data = f.client(&cfg, &cache).refresh(Default::default()).await;
    assert!(
        data.wallets[&format!("bsc/{WALLET}")]
            .error
            .as_ref()
            .unwrap()
            .contains("timestamp order")
    );
}
#[tokio::test]
async fn basic_indexed_details_render_with_an_enter_hint_without_inventing_a_block_or_ledger_event()
{
    let f = Fixture::new().await;
    let cache = Cache::new();
    f.list(vec![row(10, WALLET, OTHER)]);
    let mut view = View::default();
    view.historical.enabled = true;
    view.historical.focus = HistoricalFocus::Activity;
    view.activity.available = true;
    view.activity.loaded = true;
    view.activity.limit = 10;
    view.activity.data = f
        .client(&f.config(), &cache)
        .refresh(Default::default())
        .await;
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
    assert!(text.contains("indexed transaction"));
    assert!(!text.contains("API ledger event"));
    assert!(text.contains("Press Enter"));
    assert!(view.activity.selected().unwrap().1.needs_details());
    assert_eq!(f.server.received_requests().await.unwrap().len(), 1);
}
#[test]
fn binplorer_configuration_rejects_credentials_and_unknown_keys_and_old_detail_caches_still_load() {
    let base = format!(
        "[[wallets]]\nlabel='test'\naddress='{WALLET}'\nchains = [\"bsc\"]\n\n[chains.bsc]\n[activity.binplorer]\n"
    );
    for settings in [
        "timeout_seconds=1",
        "api_url='file:///wrong'",
        "api_url='https://example.com?apiKey=secret'",
        "api_url='https://user:password@example.com'",
        "api_key='personal'",
    ] {
        match toml::from_str::<Config>(&(base.clone() + settings)) {
            Ok(c) => assert!(c.validate().is_err(), "{settings}"),
            Err(_) => assert_eq!(settings, "api_key='personal'"),
        }
    }
    let details: crypto_portfolio_tui::activity::TransactionDetails = serde_json::from_value(
        json!({"fee":null,"wallet_signed":null,"programs":[],"balance_changes":[],"error":null}),
    )
    .unwrap();
    assert!(!details.incomplete);
}

#[tokio::test]
async fn native_details_without_calldata_finish_the_lookup_and_keep_the_missing_field_explicit() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut details = full(10, WALLET, OTHER);
    details.as_object_mut().unwrap().remove("input");
    f.respond(&format!("/getTxInfo/{}", hash(10)), details);
    let tx = f
        .client(&f.config(), &cache)
        .details(&format!("bsc/{WALLET}"), &hash(10))
        .await
        .unwrap();
    assert!(!tx.needs_details());
    assert_eq!(tx.slot, Some(1010));
    assert!(
        tx.details
            .as_ref()
            .unwrap()
            .notes
            .iter()
            .any(|line| line.contains("Calldata was not supplied"))
    );
}

#[tokio::test]
async fn duplicate_rows_at_the_requested_limit_are_not_a_successful_short_list() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut cfg = f.config();
    cfg.activity.transactions_per_wallet = 2;
    let same = row(10, WALLET, OTHER);
    f.list(vec![same.clone(), same]);
    let data = f.client(&cfg, &cache).refresh(Default::default()).await;
    let wallet = &data.wallets[&format!("bsc/{WALLET}")];
    assert!(
        wallet
            .error
            .as_ref()
            .unwrap()
            .contains("duplicate rows at its result limit")
    );
    assert!(wallet.transactions.is_empty());
}
