use super::*;
use crate::{
    chains::evm::network::Network,
    config::{ChainSettings, Config},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};

const WALLET: &str = "0x00000000000000000000000000000000000000aa";
const OTHER: &str = "0x00000000000000000000000000000000000000bb";
const TOKEN: &str = "0x00000000000000000000000000000000000000cc";

fn hash(number: u64) -> String {
    format!("0x{number:064x}")
}
fn reference(number: u64) -> Value {
    json!({"number":format!("0x{number:x}"),"hash":hash(number),"parentHash":hash(number.saturating_sub(1))})
}
fn block(number: u64) -> Block {
    Block {
        number,
        hash: B256::from_str(&hash(number)).unwrap(),
        timestamp: jiff::Timestamp::now().as_second() as u64,
    }
}
fn discovery() -> SessionDiscovery {
    SessionDiscovery {
        checkpoint: Some(Checkpoint {
            number: 300,
            hash: block(300).hash,
        }),
        tracked_contracts: BTreeSet::from([TOKEN.into()]),
        ..Default::default()
    }
}

#[derive(Default)]
struct State {
    fault: Mutex<&'static str>,
    requests: Mutex<Vec<Value>>,
    one_page: AtomicBool,
}
impl State {
    fn count(&self, method: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|body| body["method"] == method)
            .count()
    }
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
            .respond_with(move |request: &Request| {
                let body: Value = request.body_json().unwrap();
                observed.requests.lock().unwrap().push(body.clone());
                let fault = *observed.fault.lock().unwrap();
                let result = match body["method"].as_str().unwrap() {
                    "eth_getBlockByNumber" => {
                        let number = quantity(&body["params"][0]).unwrap();
                        let mut header = reference(number);
                        header["timestamp"] =
                            json!(format!("0x{:x}", jiff::Timestamp::now().as_second()));
                        if fault == "checkpoint-reorg" {
                            header["hash"] = json!(hash(number + 1));
                        }
                        header
                    }
                    "eth_getLogs" => {
                        let filter = &body["params"][0];
                        if fault == "http-timeout" || (fault == "once-timeout" && observed.count("eth_getLogs") == 1) {
                            return ResponseTemplate::new(408);
                        }
                        if fault == "http-denied" { return ResponseTemplate::new(403); }
                        let range = filter["fromBlock"] != filter["toBlock"];
                        if matches!(fault, "http-range" | "http-result-limit") && range {
                            let (code, message) = if fault == "http-range" {
                                (35, "ranges over 10000 blocks are not supported on free plan SECRET")
                            } else {
                                (38, "eth_getLogs log count exceeds limit SECRET")
                            };
                            return ResponseTemplate::new(400).set_body_json(json!({
                                "jsonrpc":"2.0","id":1,"error":{"code":code,"message":message}
                            }));
                        }
                        if fault.starts_with("http-bad-") {
                            let error = json!({"code":35,"message":"block range limit exceeded SECRET"});
                            let body = match fault {
                                "http-bad-id" => json!({"jsonrpc":"2.0","id":2,"error":error}),
                                "http-bad-version" => json!({"id":1,"error":error}),
                                "http-bad-success" => json!({"jsonrpc":"2.0","id":1,"result":[]}),
                                "http-bad-both" => json!({"jsonrpc":"2.0","id":1,"result":[],"error":error}),
                                "http-bad-plan" => json!({"jsonrpc":"2.0","id":1,"error":{"code":51,"message":"Paid feature only SECRET"}}),
                                "http-bad-rate" => json!({"jsonrpc":"2.0","id":1,"error":{"code":35,"message":"Rate limit exceeded SECRET"}}),
                                "http-bad-large" => return ResponseTemplate::new(400).set_body_string("SECRET".repeat(12000)),
                                _ => return ResponseTemplate::new(400).set_body_string("<html>SECRET</html>"),
                            };
                            return ResponseTemplate::new(400).set_body_json(body);
                        }
                        if fault == "rpc-rate" || (fault == "rpc-range" && range) || fault == "rpc-unavailable" {
                            let code = if fault == "rpc-unavailable" { -32001 } else { -32005 };
                            let message = if fault == "rpc-rate" { "Rate limit exceeded SECRET" } else { "Maximum block range exceeded SECRET" };
                            return ResponseTemplate::new(200).set_body_json(json!({"id":1,"error":{"code":code,"message":message}}));
                        }
                        if fault == "nft-transfers" {
                            let incoming = filter["topics"][1].is_null();
                            let owner = Address::from_str(WALLET).unwrap();
                            let other = Address::from_str(OTHER).unwrap();
                            json!([{
                                "address":filter["address"],
                                "blockNumber":filter[if incoming { "toBlock" } else { "fromBlock" }],
                                "blockHash":hash(if incoming { 302 } else { 301 }),
                                "logIndex":"0x0", "removed":false,
                                "topics":[format!("{:#x}",keccak256(TRANSFER)),
                                    format!("{:#x}",if incoming {other}else{owner}.into_word()),
                                    format!("{:#x}",if incoming {owner}else{other}.into_word()),
                                    format!("{:#x}",U256::from(if incoming {2}else{1}))]
                            }])
                        } else { json!([]) }
                    },
                    "eth_queryLogs" => {
                        let code = match fault {
                            "unsupported" => Some(-32601),
                            "disabled" => Some(-32004),
                            "invalid-params" => Some(-32602),
                            "block-budget" => Some(-32005),
                            "unavailable" => Some(-32001),
                            _ => None,
                        };
                        if let Some(code) = code {
                            return ResponseTemplate::new(200).set_body_json(
                                json!({"id":1,"error":{
                                    "code":code,"message":"secret.invalid?api-key=SECRET"
                                }}),
                            );
                        }
                        if fault == "http" {
                            return ResponseTemplate::new(400);
                        }
                        page(
                            &body["params"][0],
                            fault,
                            observed.one_page.load(Ordering::SeqCst),
                        )
                    }
                    other => panic!("Unexpected RPC {other}"),
                };
                ResponseTemplate::new(200).set_body_json(json!({"id":1,"result":result}))
            })
            .mount(&server)
            .await;
        Self { server, state }
    }
    fn adapter(&self, network: Network) -> Evm {
        let slug = network.slug();
        let config: Config = toml::from_str(&format!(
            "[[wallets]]\nlabel='wallet'\naddress='{WALLET}'\nchains = [\"{slug}\"]\n\n[chains.{slug}]\nrpc_url='{0}'\n",
            self.server.uri()
        ))
        .unwrap();
        match &config.chains[slug] {
            ChainSettings::Monad(chain) => {
                Evm::for_network(chain.evm_config(), config.tokens, network).unwrap()
            }
            ChainSettings::Ethereum(chain) => Evm::new(chain.clone(), config.tokens).unwrap(),
            ChainSettings::Base(chain) => {
                Evm::for_network(chain.evm_config(), config.tokens, network).unwrap()
            }
            ChainSettings::Arbitrum(chain) => {
                Evm::for_network(chain.evm_config(), config.tokens, network).unwrap()
            }
            ChainSettings::Avalanche(chain) => {
                Evm::for_network(chain.evm_config(), config.tokens, network).unwrap()
            }
            ChainSettings::Bsc(chain) => {
                Evm::for_network(chain.evm_config(), config.tokens, network).unwrap()
            }
            ChainSettings::Robinhood(chain) => {
                Evm::for_network(chain.evm_config(), config.tokens, network).unwrap()
            }
            _ => unreachable!(),
        }
    }
}

fn page(request: &Value, fault: &str, one_page: bool) -> Value {
    let from = quantity(&request["fromBlock"]).unwrap();
    let to = quantity(&request["toBlock"]).unwrap();
    assert_eq!(request["order"], "asc");
    assert!(
        request["fields"]["logs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field == "blockHash")
    );
    let cursor = if fault == "page-limit" {
        from
    } else if !one_page && from == 301 {
        310.min(to)
    } else {
        to
    };
    let mut logs = Vec::new();
    if (from != 301 || one_page) && fault != "page-limit" {
        let incoming = request["filter"]["topics"][1].is_null();
        let owner = Address::from_str(WALLET).unwrap();
        let other = Address::from_str(OTHER).unwrap();
        let topics = if incoming {
            vec![
                format!("{:#x}", keccak256(TRANSFER)),
                format!("{:#x}", other.into_word()),
                format!("{:#x}", owner.into_word()),
                hash(7),
            ]
        } else {
            vec![
                format!("{:#x}", keccak256(TRANSFER)),
                format!("{:#x}", owner.into_word()),
                format!("{:#x}", other.into_word()),
            ]
        };
        let address = if incoming {
            Network::Monad.v4_manager()
        } else {
            TOKEN
        };
        let log = json!({"address":address,"blockNumber":format!("0x{from:x}"),"blockHash":hash(from),
            "transactionHash":hash(1_000_000+from),"transactionIndex":"0x0","logIndex":"0x0",
            "topics":topics,"data":"0x","removed":false});
        logs.push(log);
    }
    let mut page = json!({"fromBlock":reference(from),"toBlock":reference(to),"cursorBlock":reference(cursor),"data":{"logs":logs}});
    match fault {
        "bad-end" => page["toBlock"]["hash"] = json!(hash(to + 1)),
        "bad-parent" => page["fromBlock"]["parentHash"] = json!(hash(from + 9)),
        "bad-start" => page["fromBlock"]["number"] = json!(format!("0x{:x}", from + 1)),
        "bad-cursor" => page["cursorBlock"] = reference(to + 1),
        "no-progress" => page["cursorBlock"] = reference(from - 1),
        "page-reorg" if from > 301 => page["fromBlock"]["parentHash"] = json!(hash(from + 9)),
        "missing-logs" => page["data"] = json!({}),
        _ => {}
    }
    if !page["data"]["logs"].as_array().is_none_or(Vec::is_empty) {
        match fault {
            "log-hash" => page["data"]["logs"][0]["blockHash"] = json!(hash(from + 9)),
            "removed" => page["data"]["logs"][0]["removed"] = json!(true),
            "outside-page" => {
                page["data"]["logs"][0]["blockNumber"] = json!(format!("0x{:x}", cursor + 1))
            }
            "wrong-filter" => page["data"]["logs"][0]["topics"][1] = json!(hash(9)),
            "bad-data" => page["data"]["logs"][0]["data"] = json!("0xzz"),
            "duplicate" => {
                let duplicate = page["data"]["logs"][0].clone();
                page["data"]["logs"].as_array_mut().unwrap().push(duplicate);
            }
            _ => {}
        }
    }
    page
}

#[tokio::test]
async fn monad_queries_full_ranges_and_follows_empty_pages_before_decoding_transfers() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter(Network::Monad);
    let mut discovery = discovery();
    let activity = adapter
        .refresh_wallet_activity(&mut discovery, &block(5300))
        .await
        .unwrap();
    assert_eq!(fixture.state.count("eth_queryLogs"), 4);
    assert_eq!(fixture.state.count("eth_getLogs"), 0);
    assert!(activity[0].transfers.contains(TOKEN));
    assert_eq!(activity[0].nfts.len(), 1);
    assert_eq!(activity[0].nfts[0].id, U256::from(7));
    assert_eq!(discovery.checkpoint.as_ref().unwrap().number, 300);
    let requests = fixture.state.requests.lock().unwrap();
    let queries = requests
        .iter()
        .filter(|r| r["method"] == "eth_queryLogs")
        .collect::<Vec<_>>();
    assert_eq!(queries[0]["params"][0]["fromBlock"], "0x12d");
    assert_eq!(queries[0]["params"][0]["toBlock"], format!("0x{:x}", 5300));
    assert_eq!(queries[1]["params"][0]["fromBlock"], format!("0x{:x}", 311));
}

#[tokio::test]
async fn a_ten_thousand_block_catchup_needs_one_query_per_topic_filter_when_pages_fit() {
    let fixture = Fixture::new().await;
    fixture.state.one_page.store(true, Ordering::SeqCst);
    fixture
        .adapter(Network::Monad)
        .refresh_wallet_activity(&mut discovery(), &block(10_300))
        .await
        .unwrap();
    assert_eq!(fixture.state.count("eth_queryLogs"), 2);
    assert_eq!(fixture.state.count("eth_getLogs"), 0);
}

#[tokio::test]
async fn unsupported_query_methods_fall_back_once_and_cache_the_capability_across_clones() {
    for fault in ["unsupported", "disabled"] {
        let fixture = Fixture::new().await;
        *fixture.state.fault.lock().unwrap() = fault;
        let adapter = fixture.adapter(Network::Monad);
        adapter
            .refresh_wallet_activity(&mut discovery(), &block(320))
            .await
            .unwrap();
        adapter
            .clone()
            .refresh_wallet_activity(&mut discovery(), &block(320))
            .await
            .unwrap();
        assert_eq!(fixture.state.count("eth_queryLogs"), 1);
        assert_eq!(fixture.state.count("eth_getLogs"), 4);
    }
}

#[tokio::test]
async fn invalid_or_incomplete_queries_fail_without_switching_to_standard_logs_or_advancing() {
    for fault in [
        "bad-end",
        "bad-parent",
        "bad-start",
        "bad-cursor",
        "no-progress",
        "page-reorg",
        "missing-logs",
        "log-hash",
        "removed",
        "outside-page",
        "wrong-filter",
        "bad-data",
        "duplicate",
        "invalid-params",
        "block-budget",
        "unavailable",
        "http",
        "page-limit",
    ] {
        let fixture = Fixture::new().await;
        *fixture.state.fault.lock().unwrap() = fault;
        let adapter = fixture.adapter(Network::Monad);
        let mut discovery = discovery();
        let error = adapter
            .refresh_wallet_activity(&mut discovery, &block(5300))
            .await
            .err()
            .unwrap_or_else(|| panic!("Accepted {fault}"));
        assert!(!format!("{error:#}").contains("SECRET"));
        assert_eq!(fixture.state.count("eth_getLogs"), 0, "{fault}");
        assert!(adapter.query_logs_supported.load(Ordering::Relaxed));
        assert_eq!(discovery.checkpoint.as_ref().unwrap().number, 300);
        if fault == "page-limit" {
            assert_eq!(fixture.state.count("eth_queryLogs"), 32);
        }
    }
}

#[tokio::test]
async fn other_networks_keep_standard_logs_and_checkpoint_reorgs_skip_querying() {
    let fixture = Fixture::new().await;
    fixture
        .adapter(Network::Ethereum)
        .refresh_wallet_activity(&mut discovery(), &block(320))
        .await
        .unwrap();
    assert_eq!(fixture.state.count("eth_queryLogs"), 0);
    assert_eq!(fixture.state.count("eth_getLogs"), 2);
    *fixture.state.fault.lock().unwrap() = "checkpoint-reorg";
    let mut discovery = discovery();
    fixture
        .adapter(Network::Monad)
        .refresh_wallet_activity(&mut discovery, &block(320))
        .await
        .unwrap();
    assert!(discovery.checkpoint.is_none());
    assert_eq!(fixture.state.count("eth_queryLogs"), 0);
}

#[tokio::test]
async fn direct_balance_networks_only_query_v4_nft_transfers_and_skip_logs_when_disabled() {
    for network in [
        Network::Base,
        Network::Arbitrum,
        Network::Avalanche,
        Network::Bsc,
        Network::Robinhood,
    ] {
        let fixture = Fixture::new().await;
        *fixture.state.fault.lock().unwrap() = "nft-transfers";
        let mut adapter = fixture.adapter(network);
        let mut cached = discovery();
        let events = adapter
            .refresh_wallet_activity(&mut cached, &block(302))
            .await
            .unwrap();
        assert_eq!(events[0].nfts.len(), 2, "{network:?}");
        assert!(events[0].transfers.is_empty());
        assert_eq!(fixture.state.count("eth_getLogs"), 2);
        for request in fixture
            .state
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request["method"] == "eth_getLogs")
        {
            assert_eq!(request["params"][0]["address"], network.v4_manager());
            assert_eq!(
                request["params"][0]["topics"][0],
                format!("{:#x}", keccak256(TRANSFER))
            );
        }
        adapter.config.protocols.uniswap_v4 = false;
        adapter
            .refresh_wallet_activity(&mut cached, &block(303))
            .await
            .unwrap();
        assert_eq!(
            fixture.state.count("eth_getLogs"),
            2,
            "No other reader consumes these events"
        );
    }
}

#[tokio::test]
async fn one_gateway_timeout_retries_the_identical_range_without_entering_single_block_mode() {
    for network in [Network::Ethereum, Network::Base] {
        let fixture = Fixture::new().await;
        *fixture.state.fault.lock().unwrap() = "once-timeout";
        let adapter = fixture.adapter(network);
        let mut cached = discovery();
        adapter
            .refresh_wallet_activity(&mut cached, &block(359))
            .await
            .unwrap();
        assert!(matches!(cached.log_mode, LogMode::Ranges));
        assert_eq!(cached.checkpoint.as_ref().unwrap().number, 300);
        let requests = fixture.state.requests.lock().unwrap();
        let logs: Vec<_> = requests
            .iter()
            .filter(|request| request["method"] == "eth_getLogs")
            .collect();
        assert_eq!(logs.len(), 3);
        assert_eq!(logs[0]["params"], logs[1]["params"]);
        assert!(
            logs.iter()
                .all(|request| request["params"][0]["fromBlock"] == "0x12d"
                    && request["params"][0]["toBlock"] == "0x167")
        );
    }
}

#[tokio::test]
async fn transient_or_unavailable_log_queries_fail_without_per_block_amplification_or_checkpoint_changes()
 {
    for (fault, expected) in [
        ("http-timeout", 3),
        ("http-denied", 1),
        ("rpc-unavailable", 1),
        ("rpc-rate", 3),
        ("http-bad-html", 1),
        ("http-bad-id", 1),
        ("http-bad-version", 1),
        ("http-bad-success", 1),
        ("http-bad-both", 1),
        ("http-bad-plan", 1),
        ("http-bad-rate", 3),
        ("http-bad-large", 1),
    ] {
        let fixture = Fixture::new().await;
        *fixture.state.fault.lock().unwrap() = fault;
        let adapter = fixture.adapter(Network::Base);
        let mut cached = discovery();
        let scope = crate::scheduling::collection::Collection::new(
            crate::config::CollectionConfig {
                maximum_retries: 2,
                ..Default::default()
            },
            None,
        );
        let error = scope
            .run(
                adapter.refresh_wallet_activity(&mut cached, &block(359)),
                None,
            )
            .await
            .unwrap()
            .err()
            .expect("The failed query must remain an error");
        assert!(!format!("{error:#}").contains("SECRET"));
        assert!(matches!(cached.log_mode, LogMode::Ranges), "{fault}");
        assert_eq!(cached.checkpoint.as_ref().unwrap().number, 300);
        assert_eq!(fixture.state.count("eth_getLogs"), expected, "{fault}");
        *fixture.state.fault.lock().unwrap() = "";
        adapter
            .refresh_wallet_activity(&mut cached, &block(359))
            .await
            .unwrap();
        assert_eq!(fixture.state.count("eth_getLogs"), expected + 2);
    }
}

#[tokio::test]
async fn explicit_range_limits_narrow_once_without_repeating_the_rejected_query() {
    let fixture = Fixture::new().await;
    *fixture.state.fault.lock().unwrap() = "rpc-range";
    let adapter = fixture.adapter(Network::Ethereum);
    let mut cached = discovery();
    adapter
        .refresh_wallet_activity(&mut cached, &block(302))
        .await
        .unwrap();
    assert!(matches!(cached.log_mode, LogMode::SingleBlock));
    assert_eq!(fixture.state.count("eth_getLogs"), 5);
    let requests = fixture.state.requests.lock().unwrap();
    let logs: Vec<_> = requests
        .iter()
        .filter(|request| request["method"] == "eth_getLogs")
        .collect();
    assert_ne!(
        logs[0]["params"][0]["fromBlock"],
        logs[0]["params"][0]["toBlock"]
    );
    assert!(
        logs[1..]
            .iter()
            .all(|request| request["params"][0]["fromBlock"] == request["params"][0]["toBlock"])
    );
}

#[tokio::test]
async fn structured_http_400_log_limits_use_the_existing_bounded_fallback() {
    for fault in ["http-range", "http-result-limit"] {
        let fixture = Fixture::new().await;
        *fixture.state.fault.lock().unwrap() = fault;
        let adapter = fixture.adapter(Network::Base);
        let mut cached = discovery();
        adapter
            .refresh_wallet_activity(&mut cached, &block(302))
            .await
            .unwrap();
        assert!(matches!(cached.log_mode, LogMode::SingleBlock));
        assert_eq!(fixture.state.count("eth_getLogs"), 5);
        assert_eq!(cached.checkpoint.as_ref().unwrap().number, 300);
    }
}

#[tokio::test]
async fn base_catch_up_splits_ranges_at_the_public_gateway_limit_without_gaps() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter(Network::Base);
    adapter
        .refresh_wallet_activity(&mut discovery(), &block(550))
        .await
        .unwrap();
    let requests = fixture.state.requests.lock().unwrap();
    let logs: Vec<_> = requests
        .iter()
        .filter(|request| request["method"] == "eth_getLogs")
        .collect();
    assert_eq!(logs.len(), 6);
    for (pair, (from, to)) in logs
        .chunks_exact(2)
        .zip([(301, 400), (401, 500), (501, 550)])
    {
        for request in pair {
            let filter = &request["params"][0];
            assert_eq!(quantity(&filter["fromBlock"]).unwrap(), from);
            assert_eq!(quantity(&filter["toBlock"]).unwrap(), to);
            assert_eq!(filter["address"], adapter.network.v4_manager());
        }
    }
}
