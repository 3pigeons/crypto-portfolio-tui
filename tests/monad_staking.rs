use alloy_primitives::{Address, B256, U256, hex};
use alloy_sol_types::SolCall;
use crypto_portfolio_tui::{
    chains::{
        evm::abi::{Call3, CallResult, ERC20, MULTICALL, Multicall3, NATIVE_CURRENCY},
        monad::{Monad, deployments::STAKING, staking::abi::Staking},
    },
    config::{ChainSettings, Config},
    model::Portfolio,
    snapshots::{
        SavedSnapshot,
        allocation::{Allocation, Grouping},
    },
    tracker::{self, ChainAdapter},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    str::FromStr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path, path_regex},
};

const WALLET: &str = "0x00000000000000000000000000000000000000aa";
const OTHER: &str = "0x00000000000000000000000000000000000000bb";
const HEAD: u64 = 121_932_236;
fn addr(value: &str) -> Address {
    Address::from_str(value).unwrap()
}
fn number(value: &str) -> Decimal {
    value.parse().unwrap()
}
fn wei(value: u64) -> U256 {
    U256::from(value) * U256::from(10).pow(U256::from(18))
}
fn encoded<T: SolCall>(value: T::Return) -> Vec<u8> {
    T::abi_encode_returns(&value)
}
fn hash(number: u64) -> String {
    format!("0x{:064x}", number + 1)
}
fn quantity(value: &Value) -> u64 {
    u64::from_str_radix(value.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
}
#[derive(Default)]
struct State {
    mode: AtomicU8,
    requests: Mutex<Vec<Value>>,
    headers: Mutex<BTreeMap<u64, usize>>,
}
struct Fixture {
    server: MockServer,
    state: Arc<State>,
}
impl Fixture {
    async fn new() -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(State::default());
        Mock::given(method("GET"))
            .and(path("/tokens"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tokens":[{
                "chainId":143,"address":"0x3bd359c1119da7da1d913d1c4d2b7c461115433a","symbol":"WMON"
            }]})))
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path_regex("^/prices/current/"))
            .respond_with(move |r: &Request| {
                assert_eq!(r.url.path(), "/prices/current/coingecko:monad");
                let coins = if observed.mode.load(Ordering::SeqCst) == 6 { json!({}) } else { json!({
                    "coingecko:monad":{"price":"0.02","decimals":18,"confidence":"0.99","timestamp":jiff::Timestamp::now().as_second()}
                }) };
                ResponseTemplate::new(200).set_body_json(json!({"coins":coins}))
            }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("POST")).and(path("/rpc"))
            .respond_with(move |r: &Request| {
                let body: Value = r.body_json().unwrap();
                observed.requests.lock().unwrap().push(body.clone());
                let mode = observed.mode.load(Ordering::SeqCst);
                let p = &body["params"];
                let result = match body["method"].as_str().unwrap() {
                    "eth_chainId" => json!("0x8f"),
                    "eth_blockNumber" => json!(format!("0x{HEAD:x}")),
                    "eth_getBlockByNumber" => {
                        let n = quantity(&p[0]);
                        let mut headers = observed.headers.lock().unwrap();
                        let count = headers.entry(n).or_default(); *count += 1;
                        json!({"number":format!("0x{n:x}"),"hash":hash(if mode==9 && n==301 && *count>=2 {999} else {n}),
                            "timestamp":format!("0x{:x}",jiff::Timestamp::now().as_second())})
                    }
                    "eth_call" => {
                        assert_eq!(p[0]["to"], MULTICALL);
                        assert_eq!(p[1]["requireCanonical"], true);
                        let pinned = B256::from_str(p[1]["blockHash"].as_str().unwrap()).unwrap();
                        let n = u64::try_from(U256::from_be_bytes(pinned.0)).unwrap()-1;
                        let batch = Multicall3::aggregate3Call::abi_decode_validate(&hex::decode(p[0]["data"].as_str().unwrap()).unwrap()).unwrap();
                        assert!(batch.calls.len()<=5, "Three business calls plus two guards");
                        let results = batch.calls.iter().map(|call| {
                            let selector = &call.callData[..4];
                            let data = if call.target == addr(MULTICALL) {
                                if selector == Multicall3::getChainIdCall::SELECTOR { encoded::<Multicall3::getChainIdCall>(U256::from(if mode==8 {1} else {143})) }
                                else if selector == Multicall3::getBlockNumberCall::SELECTOR { encoded::<Multicall3::getBlockNumberCall>(U256::from(n)) }
                                else { assert_eq!(selector, Multicall3::getEthBalanceCall::SELECTOR); encoded::<Multicall3::getEthBalanceCall>(wei(2)) }
                            } else if call.target == addr(STAKING) {
                                assert!(!call.allowFailure);
                                staking_response(selector, &call.callData, mode)
                            } else {
                                assert_eq!(selector, ERC20::balanceOfCall::SELECTOR);
                                encoded::<ERC20::balanceOfCall>(U256::ZERO)
                            };
                            CallResult {success:true,returnData:data.into()}
                        }).collect::<Vec<_>>();
                        json!(hex::encode_prefixed(Multicall3::aggregate3Call::abi_encode_returns(&results)))
                    }
                    other => panic!("Unexpected RPC {other}: staking must not scan history or withdrawal slots"),
                };
                ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result}))
            }).mount(&server).await;
        Self { server, state }
    }
    fn config(&self) -> Config {
        let url = self.server.uri();
        toml::from_str(&format!(
            r#"
[[wallets]]
label="Staker"
address="{WALLET}"
chains=["monad"]
[chains.monad]
rpc_url="{url}/rpc"
multicall_batch_size=3
[chains.monad.tokens]
registry_url="{url}/tokens"
[chains.monad.prices]
api_url="{url}"
[chains.monad.protocols]
staking=true
aave=false
neverland=false
curvance=false
morpho=false
uniswap_v3=false
uniswap_v4=false
"#
        ))
        .unwrap()
    }
    fn adapter(&self) -> Monad {
        adapter(self.config())
    }
    fn staking_batches(&self) -> Vec<Vec<Call3>> {
        self.state
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["method"] == "eth_call")
            .map(|r| {
                Multicall3::aggregate3Call::abi_decode_validate(
                    &hex::decode(r["params"][0]["data"].as_str().unwrap()).unwrap(),
                )
                .unwrap()
                .calls
                .into_iter()
                .filter(|call| call.target == addr(STAKING))
                .collect::<Vec<_>>()
            })
            .filter(|calls| !calls.is_empty())
            .collect()
    }
    fn staking_calls(&self) -> Vec<Call3> {
        self.staking_batches().into_iter().flatten().collect()
    }
}
fn adapter(config: Config) -> Monad {
    let ChainSettings::Monad(chain) = config.chains["monad"].clone() else {
        panic!()
    };
    Monad::new(chain, config.tokens).unwrap()
}
fn staking_response(selector: &[u8], data: &[u8], mode: u8) -> Vec<u8> {
    if selector == Staking::getEpochCall::SELECTOR {
        return encoded::<Staking::getEpochCall>(Staking::getEpochReturn {
            epoch: 11,
            inEpochDelayPeriod: true,
        });
    }
    if selector == Staking::getDelegationsCall::SELECTOR {
        let call = Staking::getDelegationsCall::abi_decode_validate(data).unwrap();
        assert!([addr(WALLET), addr(OTHER)].contains(&call.delegator));
        let (is_done, next, ids) = if mode == 1 {
            (true, 0, vec![])
        } else if mode == 2 {
            (true, 0, vec![7])
        } else if mode == 3 {
            (true, 0, vec![11])
        } else if mode == 17 {
            (false, call.startValId + 1, vec![])
        } else if mode == 12 {
            (true, 0, vec![0])
        } else if mode == 13 {
            (true, 0, (1..=101).collect())
        } else if call.startValId == 0 {
            (false, if mode == 10 { 7 } else { 11 }, vec![7])
        } else {
            assert_eq!(call.startValId, 11);
            (true, 0, vec![if mode == 11 { 7 } else { 11 }])
        };
        return encoded::<Staking::getDelegationsCall>(Staking::getDelegationsReturn {
            isDone: is_done,
            nextValId: next,
            valIds: ids,
        });
    }
    assert_eq!(selector, Staking::getDelegatorCall::SELECTOR);
    if mode == 7 {
        return vec![0];
    }
    let call = Staking::getDelegatorCall::abi_decode_validate(data).unwrap();
    assert!([addr(WALLET), addr(OTHER)].contains(&call.delegator));
    let mut result = Staking::getDelegatorReturn {
        stake: U256::ZERO,
        accRewardPerToken: U256::MAX,
        unclaimedRewards: U256::ZERO,
        deltaStake: U256::ZERO,
        nextDeltaStake: U256::ZERO,
        deltaEpoch: 12,
        nextDeltaEpoch: 13,
    };
    match call.validatorId {
        7 => {
            result.stake = wei(100);
            result.deltaStake = wei(2);
            result.nextDeltaStake = wei(3);
            result.unclaimedRewards = wei(1);
            if mode == 14 {
                result.deltaEpoch = 0;
            }
        }
        11 => result.stake = wei(3) / U256::from(4),
        _ => panic!("Not a currently enumerated validator"),
    }
    encoded::<Staking::getDelegatorCall>(result)
}

#[tokio::test]
async fn current_staking_reads_are_independent_of_chain_age_and_keep_missing_claims_visible() {
    for head in [300, HEAD] {
        let fixture = Fixture::new().await;
        let reader = fixture.adapter();
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("monad", reader.read_sources(head).await),
            "{:?}",
            p.errors
        );
        assert_eq!(p.total(), number("2.175")); // 2 liquid + 106 + 0.75 current staking MON.
        assert_eq!(p.unpriced(), 0); // No invented zero-valued withdrawal/reward position.
        let staking = &p.sources[&format!("monad/{WALLET}/Native staking")];
        assert_eq!(staking.positions.len(), 2);
        let active = staking
            .positions
            .iter()
            .find(|p| p.id == "validator:7")
            .unwrap();
        assert_eq!(
            active.components.iter().map(|c| c.amount).sum::<Decimal>(),
            number("106")
        );
        assert!(
            active
                .components
                .iter()
                .all(|c| c.mint == NATIVE_CURRENCY && c.symbol == "MON")
        );
        assert!(p.sources.values().all(|s| s.state_cursor == Some(head)));
        assert!(
            p.sources
                .values()
                .any(|s| s.notices.iter().any(|n| n.contains(
                    "Pending withdrawals and rewards for fully exited validators are not discovered"
                )))
        );
        assert!(p.incomplete());
        assert_eq!(
            crypto_portfolio_tui::ui::chain_status::health(&p, "monad", &p.chains["monad"]),
            crypto_portfolio_tui::ui::chain_status::Health::Current
        );
        // Two wallet-scoped enumeration pages, one epoch read and two current-state getters.
        assert_eq!(fixture.staking_calls().len(), 5);
        assert_eq!(fixture.staking_batches().len(), 4);
        fixture.state.requests.lock().unwrap().clear();
        assert!(p.apply_batch("monad", reader.read_sources(head + 1).await));
        assert_eq!(fixture.staking_calls().len(), 5);
        assert_eq!(fixture.staking_batches().len(), 4);
    }
}

#[tokio::test]
async fn first_collection_at_mainnet_height_produces_a_partial_bar_and_a_capturable_snapshot() {
    let fixture = Fixture::new().await;
    let p = tracker::snapshot(&fixture.config()).await.unwrap();
    assert!(p.errors.is_empty());
    assert_eq!(p.history.len(), 1);
    assert!(p.chains_without_balances().is_empty());
    let saved = SavedSnapshot::capture(&p, None, jiff::Timestamp::now()).unwrap();
    assert!(saved.point.partial);
    assert_eq!(
        saved.point.net_worth_usd,
        p.history.back().unwrap().total_usd
    );
    let allocation = Allocation::from_snapshot(&saved).unwrap();
    assert_eq!(allocation.net_usd, number("2.175"));
    assert_eq!(
        allocation.groups[&Grouping::Asset]
            .iter()
            .map(|a| a.assets_usd)
            .sum::<Decimal>(),
        number("2.175")
    );
}

#[tokio::test]
async fn current_enumeration_removes_exited_validators_without_claiming_withdrawal_coverage() {
    let fixture = Fixture::new().await;
    let reader = fixture.adapter();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("monad", reader.read_sources(300).await));
    fixture.state.mode.store(3, Ordering::SeqCst);
    assert!(p.apply_batch("monad", reader.read_sources(301).await));
    assert_eq!(p.total(), number("0.055"));
    assert_eq!(
        p.sources[&format!("monad/{WALLET}/Native staking")]
            .positions
            .len(),
        1
    );
    assert!(p.incomplete());
    fixture.state.mode.store(1, Ordering::SeqCst);
    fixture.state.requests.lock().unwrap().clear();
    assert!(p.apply_batch("monad", reader.read_sources(302).await));
    assert_eq!(p.total(), number("0.04"));
    assert!(p.sources.keys().all(|key| !key.ends_with("Native staking")));
    assert!(
        p.incomplete(),
        "Empty current delegations cannot rule out older withdrawal claims"
    );
    let calls = fixture.staking_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        &calls[0].callData[..4],
        Staking::getDelegationsCall::SELECTOR
    );
}

#[tokio::test]
async fn malformed_state_pagination_and_canonical_guard_failures_retain_previous_sources() {
    for mode in [7, 8, 9, 10, 11, 12, 13, 14, 17] {
        let fixture = Fixture::new().await;
        let reader = fixture.adapter();
        let mut p = Portfolio::default();
        assert!(p.apply_batch("monad", reader.read_sources(300).await));
        let previous = serde_json::to_value(&p.sources).unwrap();
        fixture.state.mode.store(mode, Ordering::SeqCst);
        fixture.state.requests.lock().unwrap().clear();
        assert!(
            !p.apply_batch("monad", reader.read_sources(301).await),
            "mode {mode}"
        );
        assert_eq!(
            serde_json::to_value(&p.sources).unwrap(),
            previous,
            "mode {mode}"
        );
        if mode == 17 {
            assert_eq!(fixture.staking_calls().len(), 32);
        }
        fixture.state.mode.store(0, Ordering::SeqCst);
        fixture.state.headers.lock().unwrap().clear();
        assert!(p.apply_batch("monad", reader.read_sources(302).await));
    }
}

#[tokio::test]
async fn missing_prices_ignored_mon_and_disabled_staking_keep_explicit_coverage() {
    let fixture = Fixture::new().await;
    fixture.state.mode.store(6, Ordering::SeqCst);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("monad", fixture.adapter().read_sources(300).await));
    assert_eq!(p.total(), Decimal::ZERO);
    assert_eq!(p.unpriced(), 3);
    let mut config = fixture.config();
    config.tokens.ignore = vec![NATIVE_CURRENCY.into()];
    fixture.state.requests.lock().unwrap().clear();
    assert!(p.apply_batch("monad", adapter(config).read_sources(300).await));
    assert_eq!(p.unpriced(), 0);
    assert!(!p.incomplete());
    assert!(fixture.staking_calls().is_empty());
    fixture.state.mode.store(0, Ordering::SeqCst);
    let mut config = fixture.config();
    let ChainSettings::Monad(chain) = config.chains.get_mut("monad").unwrap() else {
        panic!()
    };
    chain.protocols.staking = false;
    fixture.state.requests.lock().unwrap().clear();
    assert!(p.apply_batch("monad", adapter(config).read_sources(300).await));
    assert!(fixture.staking_calls().is_empty());
    assert!(!p.incomplete());
}

#[tokio::test]
async fn selected_wallets_and_identity_limits_apply_before_collection() {
    let fixture = Fixture::new().await;
    let mut config = fixture.config();
    let ChainSettings::Monad(chain) = config.chains.get_mut("monad").unwrap() else {
        panic!()
    };
    chain.wallets.push(crypto_portfolio_tui::config::Wallet {
        label: "Other".into(),
        address: OTHER.into(),
    });
    let selected = adapter(config).for_wallet(OTHER).unwrap();
    let mut p = Portfolio::default();
    assert!(p.apply_scoped_batch("monad", Some(OTHER), selected.read_sources(300).await));
    assert!(p.sources.values().all(|s| s.wallet == OTHER));
    let mut config = fixture.config();
    let ChainSettings::Monad(chain) = config.chains.get_mut("monad").unwrap() else {
        panic!()
    };
    chain.protocols.max_positions_per_wallet = 1;
    assert!(!p.apply_batch("monad", adapter(config).read_sources(300).await));
}
