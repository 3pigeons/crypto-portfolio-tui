//! Avalanche wallet history comes from Glacier, independently of balance RPCs.
use crypto_portfolio_tui::{
    activity::{ActivityClient, TransactionStatus},
    config::Config,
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
const CONTRACT: &str = "0x00000000000000000000000000000000000000cc";
static NEXT: AtomicU64 = AtomicU64::new(0);
fn hash(n: u64) -> String {
    format!("0x{n:064x}")
}
fn tx(block: u64, index: u32, from: &str, to: &str) -> Value {
    let seconds = 1700000000 + block;
    json!({"nativeTransaction":{
        "chainId":"43114","blockNumber":block.to_string(),"blockIndex":index,"blockHash":hash(10000+block),
        "txHash":hash(100000+block*100+u64::from(index)),"txStatus":"1","txType":2,
        "gasLimit":"80000","gasUsed":"21000","gasPrice":"2000000000",
        "blockTimestamp":seconds,"blockTimestampMilliseconds":seconds*1000+500,
        "from":{"address":from},"to":{"address":to},"value":"1000000000000000000",
        "method":{"callType":"NATIVE_TRANSFER","methodHash":"0x"}
    }})
}
fn erc20(from: &str, to: &str, value: &str) -> Value {
    json!({"from":{"address":from},"to":{"address":to},"logIndex":1,"value":value,
        "erc20Token":{"address":CONTRACT,"symbol":"USDC","decimals":6,"price":{"value":999999,"currencyCode":"usd"}}})
}
fn page(rows: Vec<Value>, cursor: Option<&str>) -> Value {
    let mut value = json!({"transactions":rows});
    if let Some(cursor) = cursor {
        value["nextPageToken"] = json!(cursor);
    }
    value
}
fn list_path(wallet: &str) -> String {
    format!("/v2/chains/43114/addresses/{wallet}/transactions")
}
struct Cache(PathBuf);
impl Cache {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "glacier-activity-{}-{}.json",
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
            .respond_with(move |r: &Request| {
                shared
                    .lock()
                    .unwrap()
                    .get_mut(r.url.path())
                    .unwrap_or_else(|| panic!("Unexpected GET {}", r.url.path()))
                    .pop_front()
                    .expect("No remaining Glacier response")
            })
            .mount(&server)
            .await;
        Self { server, responses }
    }
    fn response(&self, path: &str, body: ResponseTemplate) {
        self.responses
            .lock()
            .unwrap()
            .entry(path.into())
            .or_default()
            .push_back(body);
    }
    fn page(&self, rows: Vec<Value>, cursor: Option<&str>) {
        self.response(
            &list_path(WALLET),
            ResponseTemplate::new(200).set_body_json(page(rows, cursor)),
        );
    }
    fn config(&self) -> Config {
        toml::from_str(&format!(
            r#"[[wallets]]
label="Avalanche"
address="{WALLET}"
chains = ["avalanche"]


[chains.avalanche]
rpc_url="{url}/rpc"
[activity.glacier]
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
#[tokio::test]
async fn latest_ten_follow_a_short_page_cursor_with_no_startup_rpc_or_detail_reads() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let cfg = f.config();
    assert_eq!(cfg.activity.transactions_per_wallet, 10);
    f.page(
        (42..=50).rev().map(|n| tx(n, 1, WALLET, OTHER)).collect(),
        Some("opaque/+?&=#cursor"),
    );
    f.page(
        (32..=41).rev().map(|n| tx(n, 1, WALLET, OTHER)).collect(),
        Some("older"),
    );
    let client = f.client(&cfg, &cache);
    assert!(f.server.received_requests().await.unwrap().is_empty());
    let data = client.refresh(client.cached()).await;
    let wallet = &data.wallets[&format!("avalanche/{WALLET}")];
    assert!(wallet.error.is_none(), "{:?}", wallet.error);
    assert_eq!(wallet.transactions.len(), 10);
    assert_eq!(wallet.transactions[0].slot, Some(50));
    assert_eq!(wallet.transactions[9].slot, Some(41));
    assert_eq!(wallet.transactions[0].summary, "Sent 1 AVAX");
    assert!(wallet.transactions.iter().all(|t| t.details.is_some()));
    assert_eq!(
        wallet.transactions[0].at.unwrap().as_millisecond(),
        1700000050500
    );
    assert_eq!(
        client.cached().wallets[&wallet.key()].transactions.len(),
        10
    );
    let reqs = f.server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    for r in &reqs {
        assert_eq!(r.method.as_str(), "GET");
        assert_eq!(r.url.path(), list_path(WALLET));
        let query = r.url.query_pairs().collect::<BTreeMap<_, _>>();
        assert_eq!(query.get("pageSize").unwrap(), "10");
        assert_eq!(query.get("sortOrder").unwrap(), "desc");
        assert_eq!(query.get("filterSpamTokens").unwrap(), "false");
        assert!(!r.headers.contains_key("x-glacier-api-key"));
    }
    assert_eq!(
        reqs[1]
            .url
            .query_pairs()
            .find(|(k, _)| k == "pageToken")
            .unwrap()
            .1,
        "opaque/+?&=#cursor"
    );
}
#[tokio::test]
async fn indirect_erc20_nft_and_reverted_internal_activity_is_wallet_scoped_and_not_a_net_delta() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut erc = tx(50, 1, OTHER, CONTRACT);
    erc["erc20Transfers"] = json!([erc20(OTHER, WALLET, "1500000")]);
    let mut nft = tx(49, 1, OTHER, CONTRACT);
    nft["erc721Transfers"] = json!([{"from":{"address":OTHER},"to":{"address":WALLET},"erc721Token":{"address":CONTRACT,"symbol":"NFT","tokenId":"42"}}]);
    let mut multi = tx(48, 1, OTHER, CONTRACT);
    multi["erc1155Transfers"] = json!([{"from":{"address":OTHER},"to":{"address":WALLET},"value":"3","erc1155Token":{"address":CONTRACT,"tokenId":"7"}}]);
    let mut internal = tx(47, 1, OTHER, CONTRACT);
    internal["internalTransactions"] = json!([{"from":{"address":CONTRACT},"to":{"address":WALLET},"value":"2","isReverted":true}]);
    f.page(vec![erc, nft, multi, internal], None);
    let data = f
        .client(&f.config(), &cache)
        .refresh(Default::default())
        .await;
    let wallet = &data.wallets[&format!("avalanche/{WALLET}")];
    assert!(wallet.error.is_none(), "{:?}", wallet.error);
    let rows = &wallet.transactions;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].summary, "ERC-20 transfer activity");
    assert_eq!(rows[1].summary, "ERC-721 transfer activity");
    assert_eq!(rows[2].summary, "ERC-1155 transfer activity");
    assert_eq!(rows[3].summary, "Internal AVAX activity");
    let details = rows[0].details.as_ref().unwrap();
    assert!(details.notes.iter().any(|s| s.contains("1.5 USDC")));
    assert!(
        rows[1]
            .details
            .as_ref()
            .unwrap()
            .notes
            .iter()
            .any(|s| s.contains("token #42"))
    );
    assert!(
        rows[2]
            .details
            .as_ref()
            .unwrap()
            .notes
            .iter()
            .any(|s| s.contains("token #7 × 3"))
    );
    assert!(
        rows[3]
            .details
            .as_ref()
            .unwrap()
            .notes
            .iter()
            .any(|s| s.contains("reverted: yes"))
    );
    for row in rows {
        let d = row.details.as_ref().unwrap();
        assert_eq!(d.wallet_signed, Some(false));
        assert!(d.balance_changes.is_empty());
    }
    assert!(
        !std::fs::read_to_string(&cache.0)
            .unwrap()
            .contains("999999"),
        "API prices are not retained or used"
    );
}
#[tokio::test]
async fn gas_price_caps_never_become_paid_fees_and_failed_calls_are_not_completed_transfers() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let cap = tx(50, 1, WALLET, OTHER);
    let mut effective = tx(49, 1, OTHER, WALLET);
    effective["nativeTransaction"]["effectiveGasPrice"] = json!("3000000000");
    let mut legacy = tx(48, 1, WALLET, OTHER);
    legacy["nativeTransaction"]["txType"] = json!(0);
    let mut failed = tx(47, 1, WALLET, OTHER);
    failed["nativeTransaction"]["txStatus"] = json!("0");
    failed["nativeTransaction"]["value"] = json!("1");
    let mut call = tx(46, 1, WALLET, CONTRACT);
    call["nativeTransaction"]["method"] =
        json!({"callType":"CONTRACT_CALL","methodHash":"0x095ea7b3"});
    f.page(vec![cap, effective, legacy, failed, call], None);
    let data = f
        .client(&f.config(), &cache)
        .refresh(Default::default())
        .await;
    let wallet = &data.wallets[&format!("avalanche/{WALLET}")];
    assert!(wallet.error.is_none(), "{:?}", wallet.error);
    let rows = &wallet.transactions;
    assert!(rows[0].details.as_ref().unwrap().fee.is_none());
    assert!(
        rows[0]
            .details
            .as_ref()
            .unwrap()
            .notes
            .iter()
            .any(|s| s.contains("may be a cap"))
    );
    assert_eq!(
        rows[1].details.as_ref().unwrap().fee.as_deref(),
        Some("0.000063 AVAX (paid by sender)")
    );
    assert_eq!(
        rows[2].details.as_ref().unwrap().fee.as_deref(),
        Some("0.000042 AVAX")
    );
    assert_eq!(rows[3].status, TransactionStatus::Failed);
    assert_eq!(
        rows[3].summary,
        "Requested 0.000000000000000001 AVAX transfer"
    );
    assert!(rows[3].details.as_ref().unwrap().error.is_some());
    assert_eq!(rows[4].summary, "Call approve");
    assert_eq!(rows[4].details.as_ref().unwrap().programs, vec![CONTRACT]);
}
#[tokio::test]
async fn empty_pages_continue_and_overlapping_transactions_merge_transfer_notes_without_double_counting()
 {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut cfg = f.config();
    cfg.activity.transactions_per_wallet = 2;
    let mut first = tx(50, 1, WALLET, CONTRACT);
    first["erc20Transfers"] = json!([erc20(WALLET, OTHER, "1")]);
    let mut duplicate = first.clone();
    duplicate["erc20Transfers"] = json!([erc20(OTHER, WALLET, "2")]);
    f.page(vec![first], Some("a"));
    f.page(vec![], Some("b"));
    f.page(vec![duplicate, tx(49, 1, WALLET, OTHER)], None);
    let data = f.client(&cfg, &cache).refresh(Default::default()).await;
    let wallet = &data.wallets[&format!("avalanche/{WALLET}")];
    assert!(wallet.error.is_none(), "{:?}", wallet.error);
    assert_eq!(wallet.transactions.len(), 2);
    let notes = &wallet.transactions[0].details.as_ref().unwrap().notes;
    assert!(notes.iter().any(|s| s.contains("0.000001 USDC")));
    assert!(notes.iter().any(|s| s.contains("0.000002 USDC")));
    assert_eq!(f.server.received_requests().await.unwrap().len(), 3);
}
#[tokio::test]
async fn malformed_and_wrong_chain_records_keep_the_previous_cache_and_capture_time() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let client = f.client(&f.config(), &cache);
    f.page(vec![tx(50, 1, WALLET, OTHER)], None);
    let mut data = client.refresh(client.cached()).await;
    let key = format!("avalanche/{WALLET}");
    let fetched = data.wallets[&key].fetched_at;
    for kind in 0..10 {
        let mut row = tx(49, 1, WALLET, OTHER);
        match kind {
            0 => row["nativeTransaction"]["chainId"] = json!("43113"),
            1 => row["nativeTransaction"]["from"]["address"] = json!(OTHER),
            2 => row["nativeTransaction"]["blockHash"] = json!(hash(0)),
            3 => row["nativeTransaction"]["blockTimestampMilliseconds"] = json!(10),
            4 => row["nativeTransaction"]["txStatus"] = json!("2"),
            5 => row["nativeTransaction"]["blockIndex"] = json!(u64::MAX),
            6 => row["nativeTransaction"]["value"] = json!("-1"),
            7 => row["nativeTransaction"]["gasPrice"] = json!("x"),
            8 => row["nativeTransaction"]["method"]["methodHash"] = json!("invalid"),
            _ => row["nativeTransaction"]
                .as_object_mut()
                .unwrap()
                .remove("to")
                .map(|_| ())
                .unwrap(),
        }
        f.page(vec![row], None);
        data = client.refresh(data).await;
        let wallet = &data.wallets[&key];
        assert!(wallet.error.is_some(), "case {kind}");
        assert_eq!(wallet.transactions[0].slot, Some(50));
        assert_eq!(wallet.fetched_at, fetched);
    }
    assert_eq!(client.cached().wallets[&key].transactions[0].slot, Some(50));
}
#[tokio::test]
async fn page_limit_http_errors_and_repeating_or_malformed_cursors_retain_previous_data() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut cfg = f.config();
    cfg.activity.glacier.max_pages = 2;
    let client = f.client(&cfg, &cache);
    f.page(vec![tx(50, 1, WALLET, OTHER)], None);
    let mut data = client.refresh(client.cached()).await;
    let key = format!("avalanche/{WALLET}");
    let fetched = data.wallets[&key].fetched_at;
    f.page(vec![], Some("repeat"));
    f.page(vec![], Some("repeat"));
    data = client.refresh(data).await;
    assert!(
        data.wallets[&key]
            .error
            .as_ref()
            .unwrap()
            .contains("did not advance")
    );
    f.page(vec![], Some("a"));
    f.page(vec![], Some("b"));
    data = client.refresh(data).await;
    assert!(
        data.wallets[&key]
            .error
            .as_ref()
            .unwrap()
            .contains("page limit")
    );
    f.response(
        &list_path(WALLET),
        ResponseTemplate::new(200).set_body_json(json!({"transactions":[],"nextPageToken":123})),
    );
    data = client.refresh(data).await;
    assert!(data.wallets[&key].error.is_some());
    f.response(
        &list_path(WALLET),
        ResponseTemplate::new(403).set_body_string("https://secret.example/?key=hidden"),
    );
    data = client.refresh(data).await;
    let wallet = &data.wallets[&key];
    assert_eq!(wallet.fetched_at, fetched);
    assert_eq!(wallet.transactions.len(), 1);
    let e = wallet.error.as_ref().unwrap();
    assert!(e.contains("403"));
    assert!(!e.contains("hidden"));
    assert!(!e.contains("secret.example"));
}
#[tokio::test]
async fn page_order_block_hash_conflicts_and_conflicting_duplicates_are_rejected() {
    for kind in 0..3 {
        let f = Fixture::new().await;
        let cache = Cache::new();
        let first = tx(50, 2, WALLET, OTHER);
        let mut second = tx(50, 1, WALLET, OTHER);
        match kind {
            0 => {
                f.page(vec![tx(49, 1, WALLET, OTHER), first], None);
            }
            1 => {
                second["nativeTransaction"]["blockHash"] = json!(hash(123));
                f.page(vec![first, second], None);
            }
            _ => {
                second = first.clone();
                second["nativeTransaction"]["value"] = json!("2");
                f.page(vec![first, second], None);
            }
        }
        let data = f
            .client(&f.config(), &cache)
            .refresh(Default::default())
            .await;
        assert!(data.wallets[&format!("avalanche/{WALLET}")].error.is_some());
    }
}
#[tokio::test]
async fn exhausted_empty_lists_are_valid_and_disabling_glacier_skips_its_wallets() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    f.page(vec![], None);
    let mut cfg = f.config();
    let data = f.client(&cfg, &cache).refresh(Default::default()).await;
    let wallet = &data.wallets[&format!("avalanche/{WALLET}")];
    assert!(wallet.error.is_none());
    assert!(wallet.fetched_at.is_some());
    assert!(wallet.transactions.is_empty());
    cfg.activity.glacier.enabled = false;
    let disabled = f.client(&cfg, &cache);
    assert!(disabled.cached().wallets.is_empty());
    assert!(disabled.refresh(disabled.cached()).await.wallets.is_empty());
    assert_eq!(f.server.received_requests().await.unwrap().len(), 1);
}
#[tokio::test]
async fn preloaded_details_render_as_blocks_and_legacy_detail_lookup_checks_hash_chain_and_wallet()
{
    let f = Fixture::new().await;
    let cache = Cache::new();
    let row = tx(50, 1, WALLET, OTHER);
    let signature = row["nativeTransaction"]["txHash"]
        .as_str()
        .unwrap()
        .to_owned();
    f.page(vec![row.clone()], None);
    let client = f.client(&f.config(), &cache);
    let mut view = View::default();
    view.historical.enabled = true;
    view.historical.focus = HistoricalFocus::Activity;
    view.activity.available = true;
    view.activity.loaded = true;
    view.activity.limit = 10;
    view.activity.data = client.refresh(client.cached()).await;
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
        assert!(text.contains("block 50"));
        assert!(!text.contains("slot 50"));
        assert!(text.contains("Sent 1 AVAX"));
    }
    assert_eq!(f.server.received_requests().await.unwrap().len(), 1);
    let path = format!("/v1/chains/43114/transactions/{signature}");
    f.response(&path, ResponseTemplate::new(200).set_body_json(row));
    assert_eq!(
        client
            .details(&format!("avalanche/{WALLET}"), &signature)
            .await
            .unwrap()
            .slot,
        Some(50)
    );
    f.response(
        &path,
        ResponseTemplate::new(200).set_body_json(tx(49, 1, WALLET, OTHER)),
    );
    assert!(
        client
            .details(&format!("avalanche/{WALLET}"), &signature)
            .await
            .is_err()
    );
}
#[test]
fn glacier_settings_reject_bad_urls_unknown_fields_and_unbounded_pagination() {
    let base = format!(
        "[[wallets]]\nlabel='test'\naddress='{WALLET}'\nchains = [\"avalanche\"]\n\n[chains.avalanche]\n[activity.glacier]\n"
    );
    for settings in [
        "max_pages=0",
        "max_pages=65",
        "timeout_seconds=1",
        "api_url='file:///wrong'",
        "api_url='https://example.com?key=hidden'",
        "api_url='https://name:password@example.com'",
        "unexpected=true",
    ] {
        match toml::from_str::<Config>(&(base.clone() + settings)) {
            Ok(c) => assert!(c.validate().is_err(), "{settings}"),
            Err(_) => assert_eq!(settings, "unexpected=true"),
        }
    }
}

#[tokio::test]
async fn latest_ten_are_collected_independently_for_each_configured_avalanche_wallet() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let mut cfg = f.config();
    let crypto_portfolio_tui::config::ChainSettings::Avalanche(chain) =
        cfg.chains.get_mut("avalanche").unwrap()
    else {
        panic!()
    };
    chain.wallets.push(crypto_portfolio_tui::config::Wallet {
        label: "Second".into(),
        address: OTHER.into(),
    });
    let records: Vec<_> = (30..=44).rev().map(|n| tx(n, 1, OTHER, WALLET)).collect();
    f.page(records.clone(), None);
    f.response(
        &list_path(OTHER),
        ResponseTemplate::new(200).set_body_json(page(records, None)),
    );
    let data = f.client(&cfg, &cache).refresh(Default::default()).await;
    assert_eq!(data.wallets.len(), 2);
    for wallet in data.wallets.values() {
        assert!(wallet.error.is_none(), "{:?}", wallet.error);
        assert_eq!(wallet.transactions.len(), 10);
    }
    assert_eq!(
        data.wallets[&format!("avalanche/{WALLET}")].transactions[0].summary,
        "Received 1 AVAX"
    );
    assert_eq!(
        data.wallets[&format!("avalanche/{OTHER}")].transactions[0].summary,
        "Sent 1 AVAX"
    );
    assert_eq!(f.server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn list_refresh_and_legacy_details_share_the_glacier_request_queue() {
    let f = Fixture::new().await;
    let cache = Cache::new();
    let row = tx(50, 1, WALLET, OTHER);
    let signature = row["nativeTransaction"]["txHash"]
        .as_str()
        .unwrap()
        .to_owned();
    let detail_path = format!("/v1/chains/43114/transactions/{signature}");
    f.response(
        &list_path(WALLET),
        ResponseTemplate::new(200)
            .set_body_json(page(vec![row.clone()], None))
            .set_delay(std::time::Duration::from_millis(150)),
    );
    f.response(
        &detail_path,
        ResponseTemplate::new(200)
            .set_body_json(row)
            .set_delay(std::time::Duration::from_millis(150)),
    );
    let client = f.client(&f.config(), &cache);
    let key = format!("avalanche/{WALLET}");
    let started = std::time::Instant::now();
    let (data, details) = tokio::join!(
        client.refresh(client.cached()),
        client.details(&key, &signature)
    );
    assert!(data.wallets[&key].error.is_none());
    assert!(details.is_ok());
    assert!(started.elapsed() >= std::time::Duration::from_millis(280));
}
