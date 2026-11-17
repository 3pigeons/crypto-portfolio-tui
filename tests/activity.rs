//! Account history stays on demand, bounded, and separate from portfolio state.
#[path = "../src/chains/thru/proto.rs"]
#[allow(dead_code)]
mod proto;
use anyhow::{Result, bail};
use async_trait::async_trait;
use crypto_portfolio_tui::{
    activity::{
        ActivityClient, ActivityData, ActivityJobs, ActivityUpdate, Transaction, TransactionStatus,
        WalletActivity,
    },
    chains::{
        solana::Solana,
        thru::{Thru, addresses},
    },
    config::{ChainSettings, Config, TokenFilter},
    model::Portfolio,
    tracker::{ChainAdapter, ChainRuntime, SourceResult},
    ui::{self, View},
};
use jiff::Timestamp;
use prost::Message;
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
    time::Duration,
};
use tokio::sync::Barrier;
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};
const WALLET: &str = "5se1abTc4C38YWmekwVAL5uo9eprxNAjfgwcejvungZs";
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "portfolio-activity-{}-{}",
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
fn config(url: &str) -> Config {
    toml::from_str(&format!(
        r#"[[wallets]]
label="Main"
address="{WALLET}"
chains = ["solana"]

[[wallets]]
label="Betanet"
address="{0}"
chains = ["thru"]


[activity]
transactions_per_wallet = 2
[chains.solana]
rpc_url = "{url}"
[chains.thru]
rpc_url = "{url}"
"#,
        addresses::encode(&[17; 32])
    ))
    .unwrap()
}
fn signature(byte: u8) -> String {
    bs58::encode([byte; 64]).into_string()
}
fn transaction(byte: u8, slot: u64) -> Transaction {
    Transaction {
        signature: signature(byte),
        slot: Some(slot),
        block_offset: None,
        at: Some(Timestamp::now()),
        status: TransactionStatus::Success,
        summary: "Transaction".into(),
        details: None,
    }
}
fn solana(config: &Config) -> Solana {
    Solana::new(
        config.chains["solana"].as_solana().unwrap().clone(),
        TokenFilter::default(),
    )
    .unwrap()
}
fn thru(config: &Config) -> Thru {
    let ChainSettings::Thru(config) = &config.chains["thru"] else {
        panic!()
    };
    Thru::new(config.clone(), TokenFilter::default()).unwrap()
}
fn frame(value: impl Message) -> ResponseTemplate {
    let message = value.encode_to_vec();
    let mut body = vec![0];
    body.extend_from_slice(&(message.len() as u32).to_be_bytes());
    body.extend(message);
    let trailer = b"grpc-status:0\r\n";
    body.push(128);
    body.extend_from_slice(&(trailer.len() as u32).to_be_bytes());
    body.extend(trailer);
    ResponseTemplate::new(200)
        .insert_header("content-type", "application/grpc-web+proto")
        .set_body_bytes(body)
}
#[tokio::test]
async fn solana_list_is_one_count_bounded_request_with_incoming_and_failed_entries() {
    let server = MockServer::start().await;
    let cfg = config(&server.uri());
    Mock::given(method("POST")).and(path("/")).respond_with(move |request: &Request| {
        let value: Value=serde_json::from_slice(&request.body).unwrap();
        assert_eq!(value["method"],"getSignaturesForAddress");
        assert_eq!(value["params"][0],WALLET);
        assert_eq!(value["params"][1]["limit"],2);
        ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,"result":[
            {"signature":signature(1),"slot":101,"blockTime":null,"err":null,"memo":null},
            {"signature":signature(2),"slot":100,"blockTime":1700000000,"err":{"InstructionError":[0,"Custom"]},"memo":"memo\u{001b}\ntext"}
        ]}))
    }).expect(1).mount(&server).await;
    let reader = solana(&cfg);
    assert!(server.received_requests().await.unwrap().is_empty());
    let entries = reader.recent_transactions(WALLET, 2).await.unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].status, TransactionStatus::Success);
    assert_eq!(entries[1].status, TransactionStatus::Failed);
    assert!(entries[0].at.is_none());
    assert_eq!(entries[1].summary, "memo  text");
    assert!(entries.iter().all(|t| t.details.is_none()));
    assert_eq!(reader.rpc_statistics()["getSignaturesForAddress"], 1);
}
#[tokio::test]
async fn solana_details_show_incoming_token_and_native_changes_without_signer_filtering() {
    let server = MockServer::start().await;
    let sig = signature(1);
    let expected = sig.clone();
    Mock::given(method("POST")).respond_with(move |request: &Request| {
        let v: Value=serde_json::from_slice(&request.body).unwrap();
        assert_eq!(v["method"],"getTransaction");assert_eq!(v["params"][0],expected);
        let balance=|amount:&str|json!({"owner":WALLET,"mint":"USDC-mint","uiTokenAmount":{"amount":amount,"decimals":6}});
        ResponseTemplate::new(200).set_body_json(json!({"id":1,"result":{
            "slot":101,"blockTime":1700000000,
            "transaction":{"signatures":[expected],"message":{"accountKeys":[{"pubkey":"payer","signer":true},{"pubkey":WALLET,"signer":false}],"instructions":[{"programId":"program"}]}},
            "meta":{"err":null,"fee":5000,"preBalances":[90000,1000000000],"postBalances":[85000,2000000000],"preTokenBalances":[balance("1000000")],"postTokenBalances":[balance("3500000")]}
        }}))
    }).expect(1).mount(&server).await;
    let t = solana(&config(&server.uri()))
        .transaction_details(WALLET, &sig)
        .await
        .unwrap();
    let details = t.details.unwrap();
    assert_eq!(details.wallet_signed, Some(false));
    assert_eq!(details.fee.as_deref(), Some("0.000005 SOL"));
    assert_eq!(details.programs, vec!["program"]);
    assert!(
        details
            .balance_changes
            .iter()
            .any(|s| s.starts_with("+1 SOL"))
    );
    assert!(
        details
            .balance_changes
            .iter()
            .any(|s| s.starts_with("+2.5 · mint USDC-mint"))
    );
}
#[tokio::test]
async fn missing_or_mismatched_solana_details_are_errors_and_never_fake_successes() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":1,"result":null})))
        .mount(&server)
        .await;
    let reader = solana(&config(&server.uri()));
    assert!(
        reader
            .transaction_details(WALLET, &signature(1))
            .await
            .unwrap_err()
            .to_string()
            .contains("unavailable")
    );
    server.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"id":1,"result":{"slot":10,"transaction":{"signatures":[signature(2)]}}}),
        ))
        .mount(&server)
        .await;
    assert!(
        reader
            .transaction_details(WALLET, &signature(1))
            .await
            .unwrap_err()
            .to_string()
            .contains("different transaction")
    );
}
fn thru_transaction(byte: u8, slot: u64, chain: u32) -> proto::Transaction {
    proto::Transaction {
        signature: Some(proto::Signature {
            value: vec![byte; 64],
        }),
        slot: Some(slot),
        block_offset: Some(2),
        header: Some(proto::TransactionHeader {
            fee: Some(5000),
            chain_id: chain,
            fee_payer_pubkey: Some(proto::Pubkey {
                value: vec![18; 32],
            }),
            program_pubkey: Some(proto::Pubkey {
                value: addresses::decode(addresses::TOKEN_PROGRAM)
                    .unwrap()
                    .to_vec(),
            }),
        }),
        execution_result: Some(proto::TransactionExecutionResult::default()),
    }
}
#[tokio::test]
async fn thru_list_includes_other_fee_payers_and_has_details_without_per_transaction_requests() {
    let server = MockServer::start().await;
    Mock::given(path("/thru.services.v1.QueryService/GetChainInfo"))
        .respond_with(frame(proto::ChainInfo { chain_id: 2 }))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path(
        "/thru.services.v1.QueryService/ListTransactionsForAccount",
    ))
    .respond_with(|request: &Request| {
        let req = proto::ListTransactionsForAccountRequest::decode(&request.body[5..]).unwrap();
        assert_eq!(req.account.unwrap().value, vec![17; 32]);
        assert_eq!(req.page.unwrap().page_size, Some(2));
        let mut failed = thru_transaction(2, 99, 2);
        failed.execution_result.as_mut().unwrap().vm_error = -765;
        frame(proto::ListTransactionsForAccountResponse {
            page: None,
            transactions: vec![thru_transaction(1, 100, 2), failed],
        })
    })
    .expect(1)
    .mount(&server)
    .await;
    let reader = thru(&config(&server.uri()));
    let entries = reader
        .recent_transactions(&addresses::encode(&[17; 32]), 2)
        .await
        .unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries[0].at.is_none());
    let details = entries[0].details.as_ref().unwrap();
    assert_eq!(details.fee.as_deref(), Some("0.00005 THRU"));
    assert_eq!(details.wallet_signed, None);
    assert_eq!(entries[1].status, TransactionStatus::Failed);
    assert_eq!(
        addresses::decode_signature(&entries[0].signature).unwrap(),
        vec![1; 64]
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}
#[tokio::test]
async fn thru_refuses_wrong_chain_history_and_reports_database_failure() {
    let server = MockServer::start().await;
    Mock::given(path("/thru.services.v1.QueryService/GetChainInfo"))
        .respond_with(frame(proto::ChainInfo { chain_id: 2 }))
        .mount(&server)
        .await;
    Mock::given(path(
        "/thru.services.v1.QueryService/ListTransactionsForAccount",
    ))
    .respond_with(frame(proto::ListTransactionsForAccountResponse {
        page: None,
        transactions: vec![thru_transaction(1, 100, 1)],
    }))
    .mount(&server)
    .await;
    let reader = thru(&config(&server.uri()));
    assert!(
        reader
            .recent_transactions(&addresses::encode(&[17; 32]), 2)
            .await
            .unwrap_err()
            .to_string()
            .contains("different network")
    );
    server.reset().await;
    Mock::given(path(
        "/thru.services.v1.QueryService/ListTransactionsForAccount",
    ))
    .respond_with(
        ResponseTemplate::new(200)
            .insert_header("content-type", "application/grpc-web+proto")
            .insert_header("grpc-status", "14"),
    )
    .mount(&server)
    .await;
    assert!(
        reader
            .recent_transactions(&addresses::encode(&[17; 32]), 2)
            .await
            .unwrap_err()
            .to_string()
            .contains("gRPC status 14")
    );
}
struct Reader {
    state: Mutex<BTreeMap<String, Vec<Transaction>>>,
    barrier: Option<Arc<Barrier>>,
}
#[async_trait]
impl ChainAdapter for Reader {
    fn activity_reader(
        self: Arc<Self>,
        _: &crypto_portfolio_tui::config::ActivityConfig,
        _: crypto_portfolio_tui::http::Http,
    ) -> Result<Option<Arc<dyn crypto_portfolio_tui::activity::ActivityReader>>> {
        Ok(Some(crypto_portfolio_tui::activity::native_reader(self)))
    }

    async fn head(&self) -> Result<u64> {
        bail!("not a portfolio read")
    }
    async fn read_sources(&self, _: u64) -> Vec<SourceResult> {
        panic!("Activity must not fetch portfolio sources")
    }
    async fn recent_transactions(&self, wallet: &str, _: usize) -> Result<Vec<Transaction>> {
        if let Some(barrier) = &self.barrier {
            barrier.wait().await;
        }
        self.state
            .lock()
            .unwrap()
            .get(wallet)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("history unavailable"))
    }
}
fn runtime(id: &str, reader: Arc<Reader>) -> ChainRuntime {
    ChainRuntime {
        collection: Default::default(),
        id: id.into(),
        refresh_every: 100,
        poll_interval: Duration::from_secs(1),
        adapter: reader,
    }
}

#[tokio::test]
async fn activity_support_follows_adapter_registration_without_a_shared_chain_allowlist() {
    let server = MockServer::start().await;
    let dir = Directory::new();
    let wallet = "0x00000000000000000000000000000000000000aa";
    let cfg: Config = toml::from_str(&format!(
        "[[wallets]]\nlabel='Main'\naddress='{wallet}'\nchains = [\"lighter\"]\n\n[chains.lighter]\napi_url='{0}'\n",
        server.uri()
    ))
    .unwrap();
    let cache = dir.0.join("activity-cache.json");
    let reader = Arc::new(Reader {
        state: Mutex::new(BTreeMap::from([(wallet.into(), vec![transaction(1, 100)])])),
        barrier: None,
    });
    // A new reader can opt in without adding a chain/provider branch to the client.
    let client = ActivityClient::new(&cfg, &[runtime("lighter", reader)], cache.clone()).unwrap();
    assert_eq!(client.cached().wallets.len(), 1);
    assert!(server.received_requests().await.unwrap().is_empty());
    let data = client.refresh(client.cached()).await;
    assert_eq!(
        data.wallets[&format!("lighter/{wallet}")]
            .transactions
            .len(),
        1
    );

    // The production Lighter adapter does not yet provide activity. Its default
    // registration must omit the feed and its old cache without probing an API.
    let runtimes = crypto_portfolio_tui::tracker::adapters(&cfg).unwrap();
    let client = ActivityClient::new(&cfg, &runtimes, cache).unwrap();
    assert!(client.cached().wallets.is_empty());
    assert!(client.refresh(client.cached()).await.wallets.is_empty());
    assert!(server.received_requests().await.unwrap().is_empty());
}
#[tokio::test]
async fn independent_chains_overlap_and_cache_survives_restart_and_scopes_to_configured_wallets() {
    let dir = Directory::new();
    let cfg = config("https://example.com");
    let cache = dir.0.join("activity-cache.json");
    let barrier = Arc::new(Barrier::new(2));
    let a = Arc::new(Reader {
        state: Mutex::new(BTreeMap::from([(
            WALLET.into(),
            vec![transaction(1, 100), transaction(2, 101)],
        )])),
        barrier: Some(barrier.clone()),
    });
    let b = Arc::new(Reader {
        state: Mutex::new(BTreeMap::from([(
            addresses::encode(&[17; 32]),
            vec![transaction(3, 200)],
        )])),
        barrier: Some(barrier),
    });
    let runtimes = vec![runtime("solana", a), runtime("thru", b)];
    let client = ActivityClient::new(&cfg, &runtimes, cache.clone()).unwrap();
    assert!(!cache.exists());
    let data = tokio::time::timeout(Duration::from_secs(2), client.refresh(client.cached()))
        .await
        .unwrap();
    assert_eq!(data.wallets.len(), 2);
    assert_eq!(
        data.wallets[&format!("solana/{WALLET}")].transactions[0].slot,
        Some(101)
    );
    assert!(
        data.wallets
            .values()
            .all(|w| w.fetched_at.is_some() && w.error.is_none())
    );
    drop(client);
    let client = ActivityClient::new(&cfg, &runtimes, cache.clone()).unwrap();
    assert_eq!(
        client
            .cached()
            .wallets
            .values()
            .map(|w| w.transactions.len())
            .sum::<usize>(),
        3
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&cache).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let mut reduced = cfg.clone();
    reduced.chains.remove("thru");
    let client = ActivityClient::new(&reduced, &runtimes, cache).unwrap();
    assert_eq!(client.cached().wallets.len(), 1);
    assert!(
        fs::read_dir(&dir.0).unwrap().all(|p| p
            .unwrap()
            .path()
            .extension()
            .is_some_and(|e| e == "json"))
    );
}
#[tokio::test]
async fn failed_duplicate_and_oversized_refreshes_retain_cached_entries_and_original_fetch_time() {
    let dir = Directory::new();
    let mut cfg = config("https://example.com");
    cfg.chains.remove("thru");
    let reader = Arc::new(Reader {
        state: Mutex::new(BTreeMap::from([(WALLET.into(), vec![transaction(1, 100)])])),
        barrier: None,
    });
    let client = ActivityClient::new(
        &cfg,
        &[runtime("solana", reader.clone())],
        dir.0.join("cache.json"),
    )
    .unwrap();
    let mut data = client.refresh(client.cached()).await;
    let fetched = data.wallets[&format!("solana/{WALLET}")].fetched_at;
    for bad in [
        None,
        Some(vec![transaction(2, 101), transaction(2, 101)]),
        Some(vec![
            transaction(3, 101),
            transaction(4, 102),
            transaction(5, 103),
        ]),
    ] {
        reader.state.lock().unwrap().clear();
        if let Some(bad) = bad {
            reader.state.lock().unwrap().insert(WALLET.into(), bad);
        }
        data = client.refresh(data).await;
        let wallet = &data.wallets[&format!("solana/{WALLET}")];
        assert!(wallet.error.is_some());
        assert_eq!(wallet.transactions[0].slot, Some(100));
        assert_eq!(wallet.fetched_at, fetched);
    }
    fs::write(&client.cache_path, b"broken cache").unwrap();
    let recovered = client.cached();
    assert!(recovered.cache_error.is_some());
    reader
        .state
        .lock()
        .unwrap()
        .insert(WALLET.into(), Vec::new());
    let data = client.refresh(recovered).await;
    assert!(data.cache_error.is_none());
    assert!(
        data.wallets
            .values()
            .all(|w| w.transactions.is_empty() && w.error.is_none())
    );
}
#[test]
fn activity_configuration_rejects_unbounded_counts() {
    let mut cfg = config("https://example.com");
    assert!(cfg.validate().is_ok());
    for count in [0, 501, usize::MAX] {
        cfg.activity.transactions_per_wallet = count;
        assert!(cfg.validate().is_err());
    }
}
#[test]
fn activity_ui_filters_wallets_preserves_selection_and_handles_late_details() {
    let mut view = View::default();
    view.historical.enabled = true;
    view.historical.focus = ui::historical::HistoricalFocus::Activity;
    view.activity.available = true;
    view.activity.limit = 50;
    let a = WalletActivity {
        chain: "solana".into(),
        wallet: WALLET.into(),
        label: "Main".into(),
        transactions: vec![transaction(1, 100), transaction(2, 99)],
        fetched_at: Some(Timestamp::now()),
        error: None,
    };
    let b = WalletActivity {
        chain: "thru".into(),
        wallet: addresses::encode(&[17; 32]),
        label: "Betanet".into(),
        transactions: vec![transaction(3, 110)],
        fetched_at: Some(Timestamp::now()),
        error: None,
    };
    let mut data = ActivityData {
        wallets: BTreeMap::from([(a.key(), a.clone()), (b.key(), b)]),
        cache_error: None,
    };
    view.activity.apply(ActivityUpdate::Refreshed(data.clone()));
    view.activity.move_selection(true, 1);
    let identity = view.activity.selected_identity().unwrap();
    data.wallets
        .get_mut(&a.key())
        .unwrap()
        .transactions
        .insert(0, transaction(4, 101));
    view.activity.apply(ActivityUpdate::Refreshed(data));
    assert_eq!(view.activity.selected_identity(), Some(identity.clone()));
    view.activity.cycle_chain();
    assert_eq!(view.activity.chain.as_deref(), Some("solana"));
    assert!(
        view.activity
            .rows()
            .iter()
            .all(|(w, _)| w.chain == "solana")
    );
    view.activity.apply(ActivityUpdate::Details {
        wallet_key: identity.0,
        signature: identity.1,
        result: Err(anyhow::anyhow!("old selection failed")),
    });
    assert!(view.activity.message.is_none());
    for (width, height) in [(160, 44), (100, 30), (70, 23)] {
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
        assert!(text.contains("recent activity"));
        assert!(text.contains("chain: solana"));
        assert!(text.contains("transaction details"));
        assert!(text.contains("r: refresh"));
        assert!(!text.contains("wallet assets"));
        assert!(text.contains("HISTORICAL"));
    }
    view.activity.cycle_wallet();
    assert_eq!(view.activity.wallet.as_deref(), Some(WALLET));
}
#[tokio::test]
async fn background_jobs_start_only_when_requested_and_cancel_on_drop() {
    let dir = Directory::new();
    let mut cfg = config("https://example.com");
    cfg.chains.remove("thru");
    let gate = Arc::new(Barrier::new(2));
    let reader = Arc::new(Reader {
        state: Mutex::new(BTreeMap::new()),
        barrier: Some(gate),
    });
    let client =
        ActivityClient::new(&cfg, &[runtime("solana", reader)], dir.0.join("cache.json")).unwrap();
    let mut jobs = ActivityJobs::new(client);
    assert!(jobs.poll().await.is_empty());
    assert!(jobs.refresh(ActivityData::default()));
    assert!(!jobs.refresh(ActivityData::default()));
    tokio::task::yield_now().await;
    assert!(jobs.poll().await.is_empty());
    drop(jobs);
    tokio::task::yield_now().await;
    assert!(!dir.0.join("cache.json").exists());
}

#[test]
fn activity_orders_by_time_across_chains_with_undated_rows_last_and_stable_ties() {
    let entry = |id, seconds: Option<i64>, slot, offset| {
        let mut tx = transaction(id, slot);
        tx.at = seconds.and_then(|s| jiff::Timestamp::from_second(s).ok());
        tx.block_offset = Some(offset);
        tx
    };
    let wallet = |chain: &str, address: &str, transactions| WalletActivity {
        chain: chain.into(),
        wallet: address.into(),
        transactions,
        ..Default::default()
    };
    let wallets = [
        wallet("hyperliquid", "a", vec![entry(2, Some(20), 999999, 0)]),
        wallet(
            "monad",
            "a",
            vec![entry(3, Some(20), 1, 0), entry(1, Some(30), 2, 0)],
        ),
        wallet(
            "solana",
            "a",
            vec![entry(5, Some(20), 5, 1), entry(4, Some(20), 5, 2)],
        ),
        wallet("solana", "b", vec![entry(6, Some(20), 9999, 0)]),
        wallet(
            "thru",
            "a",
            vec![entry(8, None, 4, 0), entry(7, None, 99, 0)],
        ),
    ];
    let mut view = ui::activity::ActivityView {
        data: ActivityData {
            wallets: wallets.into_iter().map(|w| (w.key(), w)).collect(),
            ..Default::default()
        },
        ..Default::default()
    };
    let ids = |view: &ui::activity::ActivityView| {
        view.rows()
            .iter()
            .map(|(_, tx)| tx.signature.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&view), (1..=8).map(signature).collect::<Vec<_>>());
    view.chain = Some("solana".into());
    assert_eq!(ids(&view), vec![signature(4), signature(5), signature(6)]);
    view.wallet = Some("b".into());
    assert_eq!(ids(&view), vec![signature(6)]);
}

#[test]
fn details_that_supply_timestamps_reorder_rows_without_changing_the_selected_transaction() {
    let mut first = transaction(1, 100);
    first.at = jiff::Timestamp::from_second(100).ok();
    let mut second = transaction(2, 200);
    second.at = None;
    let wallet = WalletActivity {
        chain: "solana".into(),
        wallet: WALLET.into(),
        transactions: vec![first, second.clone()],
        ..Default::default()
    };
    let key = wallet.key();
    let mut view = ui::activity::ActivityView::default();
    view.apply(ActivityUpdate::Refreshed(ActivityData {
        wallets: BTreeMap::from([(key.clone(), wallet)]),
        ..Default::default()
    }));
    let selected = view.selected_identity();
    second.at = jiff::Timestamp::from_second(200).ok();
    view.apply(ActivityUpdate::Details {
        wallet_key: key.clone(),
        signature: second.signature.clone(),
        result: Ok(Box::new(second.clone())),
    });
    assert_eq!(
        view.selected_identity(),
        selected,
        "An unselected row moving above the selection must not steal focus"
    );
    assert_eq!(view.table.selected(), Some(1));
    view.move_selection(false, 1);
    let selected = view.selected_identity();
    second.at = jiff::Timestamp::from_second(50).ok();
    view.apply(ActivityUpdate::Details {
        wallet_key: key,
        signature: second.signature.clone(),
        result: Ok(Box::new(second)),
    });
    assert_eq!(
        view.selected_identity(),
        selected,
        "The selected transaction stays selected when it changes position"
    );
    assert_eq!(view.table.selected(), Some(1));
}
