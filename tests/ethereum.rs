use alloy_primitives::{Address, U256, hex};
use alloy_sol_types::{SolCall, SolValue};
use crypto_portfolio_tui::{
    chains::ethereum::{
        Ethereum,
        abi::{self, CallResult, ERC20, MULTICALL, Multicall3, NATIVE_ETH},
        prices,
    },
    config::{ChainSettings, Config, EthereumPriceConfig},
    model::{Portfolio, TokenTrust},
    tracker::{self, ChainAdapter},
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path, path_regex},
};

const WALLET_A: &str = "0x00000000000000000000000000000000000000aa";
const WALLET_B: &str = "0x00000000000000000000000000000000000000bb";
const TOKEN_A: &str = "0x1111111111111111111111111111111111111111";
const TOKEN_B: &str = "0x2222222222222222222222222222222222222222";
const CUSTOM: &str = "0xcccccccccccccccccccccccccccccccccccccccc";
const STETH: &str = "0xae7ab96520de3a18e5e111b5eaab095312d7fe84";
const ZERO_TOKEN: &str = "0x4444444444444444444444444444444444444444";

fn config(url: &str) -> Config {
    toml::from_str(&format!(
        r#"[[wallets]]
label = "First"
address = "{WALLET_A}"
chains = ["ethereum"]

[[wallets]]
label = "Second"
address = "{WALLET_B}"
chains = ["ethereum"]


[chains.ethereum]
rpc_url = "{url}"
multicall_batch_size = 2
[chains.ethereum.tokens]
registry_url = "{url}/tokens"
[chains.ethereum.prices]
api_url = "{url}"
[chains.ethereum.protocols]
aave = false
uniswap_v3 = false
uniswap_v4 = false
morpho=false
spark=false
maple=false
fluid=false
pendle=false
curve=false
convex=false
compound_v3 = false
[tokens]
include = ["{CUSTOM}"]
"#
    ))
    .unwrap()
}

fn adapter(config: &Config) -> Ethereum {
    let ChainSettings::Ethereum(chain) = &config.chains["ethereum"] else {
        panic!("Expected Ethereum settings")
    };
    Ethereum::new(chain.clone(), config.tokens.clone()).unwrap()
}

#[derive(Default)]
struct State {
    core_balance: AtomicBool,
    reorg: AtomicBool,
    truncated: AtomicBool,
    wrong_chain: AtomicBool,
    wrong_block: AtomicBool,
    fail_balance: AtomicBool,
    fail_metadata: AtomicBool,
    bad_price_decimals: AtomicBool,
    registry_failure: AtomicBool,
    headers: AtomicUsize,
    multicalls: AtomicUsize,
    metadata: Mutex<BTreeMap<String, usize>>,
    price_keys: Mutex<BTreeSet<String>>,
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
        Mock::given(method("GET"))
            .and(path("/tokens"))
            .respond_with(move |_: &Request| {
                if observed.registry_failure.load(Ordering::SeqCst) {
                    return ResponseTemplate::new(404);
                }
                ResponseTemplate::new(200).set_body_json(json!({"tokens":[
                    {"chainId":1,"address":TOKEN_A,"symbol":"TOKEN_A","decimals":5},
                    {"chainId":1,"address":TOKEN_B,"symbol":"TOKEN_B","decimals":6},
                    {"chainId":1,"address":ZERO_TOKEN,"symbol":"ZERO","decimals":18},
                    {"chainId":137,"address":"not-an-ethereum-mainnet-entry","symbol":"OTHER_CHAIN"}
                ]}))
            })
            .expect(1)
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("GET"))
            .and(path_regex("^/prices/current/"))
            .respond_with(move |request: &Request| {
                let mut coins = serde_json::Map::new();
                for key in request
                    .url
                    .path()
                    .trim_start_matches("/prices/current/")
                    .split(',')
                {
                    observed.price_keys.lock().unwrap().insert(key.into());
                    let (price, decimals) = if key == "coingecko:ethereum" {
                        (2000, None)
                    } else if key == prices::price_key(TOKEN_A) {
                        (
                            2,
                            Some(if observed.bad_price_decimals.load(Ordering::SeqCst) {
                                6
                            } else {
                                18
                            }),
                        )
                    } else if key == prices::price_key(TOKEN_B) {
                        (1, Some(6))
                    } else if key == prices::price_key(CUSTOM) {
                        (5, Some(18))
                    } else if key == prices::price_key(STETH) {
                        (2100, Some(18))
                    } else {
                        panic!("Unsolicited price request: {key}")
                    };
                    let mut row =
                        json!({"price":price,"timestamp":Timestamp::now().as_second(),"confidence":0.99});
                    if let Some(decimals) = decimals {
                        row["decimals"] = json!(decimals);
                    }
                    coins.insert(key.into(), row);
                }
                ResponseTemplate::new(200).set_body_json(json!({"coins":coins}))
            })
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("POST")).respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let params = &body["params"];
            let result = match body["method"].as_str().unwrap() {
                "eth_chainId" => json!("0x1"),
                "eth_blockNumber" => json!("0x12c"),
                "eth_getBlockByNumber" => {
                    let number = u64::from_str_radix(params[0].as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
                    let count = observed.headers.fetch_add(1, Ordering::SeqCst);
                    let hash_number = number + u64::from(observed.reorg.load(Ordering::SeqCst) && count % 2 == 1);
                    json!({"number":format!("0x{number:x}"),"hash":format!("0x{hash_number:064x}"),"timestamp":format!("0x{:x}",Timestamp::now().as_second())})
                },
                "eth_call" => {
                    observed.multicalls.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(params[0]["to"], MULTICALL);
                    assert_eq!(params[1]["requireCanonical"], true);
                    assert!(params[1].get("blockNumber").is_none());
                    let hash = params[1]["blockHash"].as_str().unwrap();
                    let block = u64::from_str_radix(hash.trim_start_matches("0x"),16).unwrap();
                    let bytes = hex::decode(params[0]["data"].as_str().unwrap()).unwrap();
                    let batch = Multicall3::aggregate3Call::abi_decode_validate(&bytes).unwrap();
                    assert!(batch.calls.len() <= 4); // Two user calls plus two context guards.
                    let mut results = Vec::new();
                    for call in batch.calls {
                        let target = format!("{:#x}", call.target);
                        let selector = &call.callData[..4];
                        let mut success = true;
                        let data = if target == MULTICALL && selector == Multicall3::getChainIdCall::SELECTOR {
                            U256::from(if observed.wrong_chain.load(Ordering::SeqCst) { 2 } else { 1 }).abi_encode()
                        } else if target == MULTICALL && selector == Multicall3::getBlockNumberCall::SELECTOR {
                            U256::from(block + u64::from(observed.wrong_block.load(Ordering::SeqCst))).abi_encode()
                        } else if target == MULTICALL && selector == Multicall3::getEthBalanceCall::SELECTOR {
                            let wallet = Multicall3::getEthBalanceCall::abi_decode_validate(&call.callData).unwrap().wallet;
                            U256::from(if wallet == Address::from_str(WALLET_A).unwrap() { 1_500_000_000_000_000_000_u64 } else { 200_000_000_000_000_000 }).abi_encode()
                        } else if selector == ERC20::balanceOfCall::SELECTOR {
                            let wallet = ERC20::balanceOfCall::abi_decode_validate(&call.callData).unwrap().wallet;
                            if target == ZERO_TOKEN && observed.fail_balance.load(Ordering::SeqCst) { success = false; }
                            let first = wallet == Address::from_str(WALLET_A).unwrap();
                            let raw = match (target.as_str(), first) {
                                (STETH, true) if observed.core_balance.load(Ordering::SeqCst) => "250000000000000000",
                                (TOKEN_A, true) => "1250000000000000000", (TOKEN_A, false) => "500000000000000000",
                                (TOKEN_B, true) => "2000000", (CUSTOM, true) => "100000000000000000000", _ => "0",
                            };
                            U256::from_str(raw).unwrap().abi_encode()
                        } else if selector == ERC20::decimalsCall::SELECTOR {
                            *observed.metadata.lock().unwrap().entry(target.clone()).or_default() += 1;
                            if target == TOKEN_A && observed.fail_metadata.load(Ordering::SeqCst) { success = false; }
                            ERC20::decimalsCall::abi_encode_returns(&(if target == TOKEN_B { 6_u8 } else { 18_u8 }))
                        } else if selector == ERC20::symbolCall::SELECTOR { "CUSTOM".to_owned().abi_encode() }
                        else { panic!("Unexpected contract call") };
                        results.push(CallResult { success, returnData: data.into() });
                    }
                    if observed.truncated.load(Ordering::SeqCst) { results.pop(); }
                    json!(hex::encode_prefixed(Multicall3::aggregate3Call::abi_encode_returns(&results)))
                },
                method => panic!("Unexpected RPC method {method}"),
            };
            ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result}))
        }).mount(&server).await;
        Self { server, state }
    }
    fn config(&self) -> Config {
        config(&self.server.uri())
    }
}

#[tokio::test]
async fn same_block_batched_wallets_bootstrap_once_and_share_metadata_and_prices() {
    let fixture = Fixture::new().await;
    let config = fixture.config();
    config.validate().unwrap();
    let adapter = adapter(&config);
    let copy = adapter.clone();
    let (_, batch) = tokio::join!(adapter.bootstrap(), copy.read_sources(300));
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("ethereum", batch),
        "{:?}",
        portfolio.errors
    );
    assert_eq!(portfolio.total(), Decimal::new(34055, 1));
    assert!(!portfolio.incomplete());
    assert_eq!(portfolio.unverified(), 1);
    assert!(
        portfolio
            .sources
            .values()
            .all(|source| source.state_cursor == Some(300))
    );
    assert_eq!(
        portfolio.sources[&format!("ethereum/{WALLET_A}/Wallet")]
            .positions
            .iter()
            .find(|p| p.mint.as_deref() == Some(TOKEN_A))
            .unwrap()
            .amount,
        Some(Decimal::new(125, 2))
    );
    assert!(
        !fixture
            .state
            .price_keys
            .lock()
            .unwrap()
            .contains(&prices::price_key(CUSTOM))
    );
    portfolio.sample();
    assert_eq!(portfolio.history.len(), 1);
    assert_eq!(portfolio.chains["ethereum"].snapshot_cursor, Some(300));
    assert_eq!(fixture.state.multicalls.load(Ordering::SeqCst), 14);
    assert!(portfolio.apply_batch("ethereum", copy.read_sources(301).await));
    let metadata = fixture.state.metadata.lock().unwrap();
    assert_eq!(metadata[TOKEN_A], 2); // Once per refresh, shared by two wallets.
    assert_eq!(metadata[TOKEN_B], 2);
    assert!(!metadata.contains_key(ZERO_TOKEN));
}

#[tokio::test]
async fn reorg_incomplete_chunks_wrong_chain_and_wrong_block_retain_the_previous_snapshot() {
    for fault in 0..4 {
        let fixture = Fixture::new().await;
        let adapter = adapter(&fixture.config());
        let mut portfolio = Portfolio::default();
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
        let total = portfolio.total();
        match fault {
            0 => fixture.state.reorg.store(true, Ordering::SeqCst),
            1 => fixture.state.truncated.store(true, Ordering::SeqCst),
            2 => fixture.state.wrong_chain.store(true, Ordering::SeqCst),
            _ => fixture.state.wrong_block.store(true, Ordering::SeqCst),
        }
        assert!(!portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
        assert_eq!(portfolio.total(), total);
        assert_eq!(portfolio.chains["ethereum"].snapshot_cursor, Some(300));
        assert!(portfolio.errors.contains_key("ethereum/snapshot"));
    }
}

#[tokio::test]
async fn failed_contract_reads_are_visible_and_invalid_decimals_never_create_zero_balances() {
    for bad_price in [false, true] {
        let fixture = Fixture::new().await;
        fixture.state.fail_balance.store(true, Ordering::SeqCst);
        fixture
            .state
            .fail_metadata
            .store(!bad_price, Ordering::SeqCst);
        fixture
            .state
            .bad_price_decimals
            .store(bad_price, Ordering::SeqCst);
        let adapter = adapter(&fixture.config());
        let mut portfolio = Portfolio::default();
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
        assert_eq!(portfolio.total(), Decimal::from(3402));
        assert!(portfolio.incomplete());
        assert_eq!(portfolio.unpriced(), 2);
        for source in portfolio.sources.values() {
            assert!(
                source
                    .notices
                    .iter()
                    .any(|notice| notice.contains("holdings are unknown"))
            );
            let position = source
                .positions
                .iter()
                .find(|p| p.mint.as_deref() == Some(TOKEN_A))
                .unwrap();
            assert!(position.net_usd.is_none());
            assert!(position.valuation_error.is_some());
        }
    }
}

#[tokio::test]
async fn manual_allowance_and_ignore_are_independent_of_registry_and_display_inclusion() {
    let fixture = Fixture::new().await;
    let mut config = fixture.config();
    config
        .tokens
        .allow
        .push(CUSTOM.to_uppercase().replacen("0X", "0x", 1));
    config.tokens.ignore.push(TOKEN_A.into());
    let adapter = adapter(&config);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    assert_eq!(portfolio.total(), Decimal::from(3902));
    assert_eq!(portfolio.unverified(), 0);
    let positions = &portfolio.sources[&format!("ethereum/{WALLET_A}/Wallet")].positions;
    let custom = positions
        .iter()
        .find(|p| p.mint.as_deref() == Some(CUSTOM))
        .unwrap();
    assert_eq!(custom.trust, Some(TokenTrust::UserAllowed));
    assert_eq!(custom.name, "CUSTOM");
    assert!(
        positions
            .iter()
            .find(|p| p.mint.as_deref() == Some(TOKEN_A))
            .unwrap()
            .ignored
    );
    assert!(
        !fixture
            .state
            .price_keys
            .lock()
            .unwrap()
            .contains(&prices::price_key(TOKEN_A))
    );
}

#[tokio::test]
async fn a_failed_startup_registry_is_cached_while_native_eth_remains_available() {
    let fixture = Fixture::new().await;
    fixture.state.registry_failure.store(true, Ordering::SeqCst);
    let adapter = adapter(&fixture.config());
    let mut portfolio = Portfolio::default();
    for block in [300, 301] {
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(block).await));
        assert_eq!(portfolio.total(), Decimal::from(3400));
        assert!(portfolio.incomplete());
        assert!(portfolio.sources.values().all(|source| {
            source
                .notices
                .iter()
                .any(|notice| notice.contains("startup token list"))
        }));
    }
}

#[tokio::test]
async fn core_staking_tokens_are_tracked_without_manual_allowances_or_registry_entries() {
    let fixture = Fixture::new().await;
    fixture.state.core_balance.store(true, Ordering::SeqCst);
    let adapter = adapter(&fixture.config());
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    let source = &portfolio.sources[&format!("ethereum/{WALLET_A}/Wallet")];
    let steth = source
        .positions
        .iter()
        .find(|position| position.mint.as_deref() == Some(STETH))
        .unwrap();
    assert_eq!(steth.name, "stETH");
    assert_eq!(steth.trust, Some(TokenTrust::Verified));
    assert_eq!(steth.amount, Some(Decimal::new(25, 2)));
    assert_eq!(steth.net_usd, Some(Decimal::from(525)));
    assert_eq!(portfolio.total(), Decimal::new(39305, 1));
    assert_eq!(fixture.state.metadata.lock().unwrap()[STETH], 1);
}

#[test]
fn ethereum_quantities_are_exact_and_prices_respect_time_confidence_and_contract_identity() {
    assert_eq!(abi::amount(U256::from(1), 18).unwrap(), Decimal::new(1, 18));
    assert_eq!(
        abi::amount(
            U256::from_str("100000000000000000000000000000000000000").unwrap(),
            18
        )
        .unwrap(),
        Decimal::from_str("100000000000000000000").unwrap()
    );
    assert!(abi::amount(U256::MAX, 18).is_err());
    assert!(abi::amount(U256::from(1), 29).is_err());
    assert!(
        abi::amount(
            U256::from_str("1000000000000000000000000000001").unwrap(),
            18
        )
        .is_err()
    );
    let requested = BTreeSet::from([NATIVE_ETH.into(), TOKEN_A.into()]);
    let settings = EthereumPriceConfig::default();
    for (age, confidence, expected) in [
        (1200, 0.99, true),
        (1201, 0.99, false),
        (0, 0.5, false),
        (-61, 0.99, false),
    ] {
        let value = json!({"coins": {prices::price_key(NATIVE_ETH): {"price":2000,"timestamp":10000-age,"confidence":confidence}, "ethereum:unrequested":{"price":999999,"timestamp":10000,"confidence":1}}});
        let prices = prices::parse_prices(&value, &requested, &settings, 10000).unwrap();
        assert_eq!(prices.contains_key(NATIVE_ETH), expected);
        assert!(!prices.contains_key("unrequested"));
    }
}

#[test]
fn config_and_factory_keep_chain_specific_addresses_intervals_and_unknown_fields_separate() {
    let mut config = config("https://example.com");
    config.validate().unwrap();
    let runtimes = tracker::adapters(&config).unwrap();
    assert_eq!(runtimes[0].id, "ethereum");
    assert_eq!(runtimes[0].refresh_every, 5);
    assert_eq!(runtimes[0].poll_interval.as_millis(), 5000);
    let ChainSettings::Ethereum(chain) = config.chains.get_mut("ethereum").unwrap() else {
        unreachable!()
    };
    chain.wallets.push(chain.wallets[0].clone());
    chain.wallets.last_mut().unwrap().address = WALLET_A.to_uppercase().replacen("0X", "0x", 1);
    assert!(config.validate().is_err());
    assert!(
        toml::from_str::<Config>(
            "wallets = []\n\n[chains.ethereum]\nrpc_url='https://example.com'\nrefresh_every_slots=100"
        )
        .is_err()
    );
    assert!(
        toml::from_str::<Config>(
            "wallets = []\n\n[chains.unknown]\nrpc_url='https://example.com'\n"
        )
        .is_err()
    );
}

#[tokio::test]
async fn ethereum_and_solana_aggregate_with_independent_config_and_visible_chain_units() {
    let fixture = Fixture::new().await;
    let mut config = fixture.config();
    let mut solana: Config = toml::from_str(include_str!("../portfolio.example.toml")).unwrap();
    solana
        .chains
        .get_mut("solana")
        .unwrap()
        .as_solana_mut()
        .unwrap()
        .wallets[0]
        .address = "5se1abTc4C38YWmekwVAL5uo9eprxNAjfgwcejvungZs".into();
    config
        .chains
        .insert("solana".into(), solana.chains.remove("solana").unwrap());
    config.validate().unwrap();
    let runtimes = tracker::adapters(&config).unwrap();
    assert_eq!(
        runtimes
            .iter()
            .find(|runtime| runtime.id == "ethereum")
            .unwrap()
            .refresh_every,
        5
    );
    assert_eq!(
        runtimes
            .iter()
            .find(|runtime| runtime.id == "solana")
            .unwrap()
            .refresh_every,
        100
    );
    let ethereum = adapter(&config);
    let mut portfolio = crypto_portfolio_tui::demo::portfolio();
    assert!(portfolio.apply_batch("ethereum", ethereum.read_sources(300).await));
    assert_eq!(portfolio.total(), Decimal::new(486505, 1));
    let status = portfolio.chains.get_mut("ethereum").unwrap();
    status.cursor = Some(305);
    status.next_refresh_cursor = Some(310);
    portfolio.sample();
    let mut view = crypto_portfolio_tui::ui::View {
        chain: Some("ethereum".into()),
        ..Default::default()
    };
    view.move_selection(true, &portfolio, &config.tokens);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 42)).unwrap();
    terminal
        .draw(|frame| {
            crypto_portfolio_tui::ui::draw(
                frame,
                &portfolio,
                &mut view,
                &config.tokens,
                &config.chart,
                false,
            )
        })
        .unwrap();
    let text = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(text.contains("head block 305"));
    assert!(text.contains("data ") && text.contains("In 5 blocks"));
    assert!(
        crypto_portfolio_tui::ui::chain_status::header_line(&portfolio, Some("solana"), 160)
            .to_string()
            .contains("head slot")
    );
    assert!(text.contains("state block 300"));
    assert!(text.contains("ethereum/First"));
}

#[tokio::test]
async fn wallet_scopes_exclude_other_addresses_from_multicall_and_share_the_registry() {
    let fixture = Fixture::new().await;
    let adapter = adapter(&fixture.config());
    assert_eq!(adapter.wallet_addresses(), [WALLET_A, WALLET_B]);
    assert!(adapter.for_wallet("unconfigured").is_none());
    let reader = adapter.for_wallet(WALLET_B).unwrap();
    assert_eq!(reader.wallet_addresses(), [WALLET_B]);
    let mut portfolio = Portfolio::default();
    for cursor in [300, 301] {
        assert!(portfolio.apply_scoped_batch(
            "ethereum",
            Some(WALLET_B),
            reader.read_sources(cursor).await
        ));
        assert!(
            portfolio
                .sources
                .values()
                .all(|source| source.wallet == WALLET_B)
        );
    }
    for request in fixture.server.received_requests().await.unwrap() {
        if request.method.as_str() != "POST" {
            continue;
        }
        let body: Value = request.body_json().unwrap();
        if body["method"] != "eth_call" {
            continue;
        }
        let bytes = hex::decode(body["params"][0]["data"].as_str().unwrap()).unwrap();
        for call in Multicall3::aggregate3Call::abi_decode_validate(&bytes)
            .unwrap()
            .calls
        {
            let selector = &call.callData[..4];
            let owner = if selector == ERC20::balanceOfCall::SELECTOR {
                Some(
                    ERC20::balanceOfCall::abi_decode_validate(&call.callData)
                        .unwrap()
                        .wallet,
                )
            } else if selector == Multicall3::getEthBalanceCall::SELECTOR {
                Some(
                    Multicall3::getEthBalanceCall::abi_decode_validate(&call.callData)
                        .unwrap()
                        .wallet,
                )
            } else {
                None
            };
            if let Some(owner) = owner {
                assert_eq!(owner, Address::from_str(WALLET_B).unwrap());
            }
        }
    }
    // The full-wallet reader reuses the selected reader's bootstrap metadata.
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(302).await));
    assert_eq!(portfolio.sources.len(), 2);
}
