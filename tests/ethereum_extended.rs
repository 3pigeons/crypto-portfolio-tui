use alloy_primitives::{Address, B256, U256, hex, keccak256};
use alloy_sol_types::{SolCall, SolValue};
use crypto_portfolio_tui::{
    chains::ethereum::{
        Ethereum,
        abi::{CallResult, ERC20, MULTICALL, Multicall3},
        protocols::{
            aave::{self, DataProvider, LendingPool, ReserveToken},
            convex::{Booster, RewardPool},
            curve::{self, Gauge, LegacyPool, Pool},
            fluid::{self, DexTokens},
            fluid_abi::*,
            morpho::{self, Blue, FactoryV1, FactoryV2, Irm, MarketParams, MarketState},
            pendle::{
                self, Market, Oracle, SY, Static, TokenAmount, UserMarketInfo, UserPYInfo,
                UserSYInfo, YieldToken,
            },
            vaults::{MapleManager, MapleQueue, SparkIntents, Vault},
        },
    },
    config::{ChainSettings, Config},
    model::Portfolio,
    tracker::ChainAdapter,
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path, path_regex},
};

const OWNER: &str = "0x00000000000000000000000000000000000000aa";
const A: &str = "0x1111111111111111111111111111111111111111";
const B: &str = "0x2222222222222222222222222222222222222222";
const MV1: &str = "0x3333333333333333333333333333333333333333";
const MV2: &str = "0x3434343434343434343434343434343434343434";
const FT: &str = "0x3535353535353535353535353535353535353535";
const LP: &str = "0x4444444444444444444444444444444444444444";
const CPOOL: &str = "0x4545454545454545454545454545454545454545";
const META: &str = "0x4646464646464646464646464646464646464646";
const MPOOL: &str = "0x4747474747474747474747474747474747474747";
const GAUGE: &str = "0x4848484848484848484848484848484848484848";
const DEPOSIT: &str = "0x4949494949494949494949494949494949494949";
const REWARDS: &str = "0x4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a";
const EXTRA: &str = "0x4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b";
const PT: &str = "0x5555555555555555555555555555555555555555";
const YT: &str = "0x5656565656565656565656565656565656565656";
const SY_TOKEN: &str = "0x5757575757575757575757575757575757575757";
const MARKET: &str = "0x5858585858585858585858585858585858585858";
const DEX: &str = "0x6060606060606060606060606060606060606060";
const FVAULT: &str = "0x6161616161616161616161616161616161616161";
const SP_USDC: &str = "0x28b3a8fb53b741a8fd78c0fb9a6b2393d896a43d";
const ST_USDS: &str = "0x99cd4ec3f88a45940936f469e4bb72a2a701eeb9";
const MAPLES: [&str; 3] = [
    "0x80ac24aa929eaf5013f6436cda2a7ba190f5cc0b",
    "0x356b8d89c1e1239cbbb9de4815c39a1474d5ba7d",
    "0x87b65c4aaffa76881f9e96f3e7ed945ddfc3cd7a",
];
fn addr(s: &str) -> Address {
    Address::from_str(s).unwrap()
}
fn enc<T: SolCall>(value: T::Return) -> Vec<u8> {
    T::abi_encode_returns(&value)
}
fn params(idle: bool) -> MarketParams {
    let mut params = MarketParams {
        loanToken: addr(B),
        collateralToken: addr(MV1),
        oracle: Address::repeat_byte(0x70),
        irm: Address::repeat_byte(0x71),
        lltv: U256::from(800_000_000_000_000_000_u64),
    };
    if idle {
        params.collateralToken = Address::ZERO;
        params.oracle = Address::ZERO;
        params.irm = Address::ZERO;
        params.lltv = U256::ZERO;
    }
    params
}
fn market_id(idle: bool) -> B256 {
    keccak256(params(idle).abi_encode())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Morpho,
    Spark,
    Maple,
    Fluid,
    Pendle,
    Curve,
    Convex,
}
struct State {
    mode: Mode,
    fault: AtomicBool,
    missing_b: AtomicBool,
    closed: AtomicBool,
    expired: AtomicBool,
    oracle_cold: AtomicBool,
    maple_legacy: AtomicBool,
    morpho_idle: AtomicBool,
    receipt_state: AtomicUsize,
    bad_log: AtomicBool,
    unknown_receipt: AtomicBool,
    unknown_gauge: AtomicBool,
    reorg: AtomicBool,
    simulations: AtomicUsize,
    receipt_reads: AtomicUsize,
    logs: AtomicUsize,
    empty: AtomicBool,
    emit_position: AtomicBool,
    single_block_logs: AtomicBool,
    gauge_reads: AtomicUsize,
    convex_reads: AtomicUsize,
    pendle_reads: AtomicUsize,
    indexed: AtomicBool,
    index_empty: AtomicBool,
    index_bad: AtomicBool,
    index_calls: AtomicUsize,
    reward_token_reads: AtomicUsize,
    large_catalog: AtomicBool,
    index_outage: AtomicBool,
    empty_convex_catalog: AtomicBool,
    unused_reads: AtomicUsize,
    curve_hint_down: AtomicBool,
    unrelated_stake: AtomicBool,
    convex_deposit_only: AtomicBool,
    convex_stake_reads: AtomicUsize,
    omit_vault_receipts: AtomicBool,
    vault_share_reads: AtomicUsize,
}
struct Fixture {
    server: MockServer,
    state: Arc<State>,
}
impl Fixture {
    async fn new(mode: Mode) -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(State {
            mode,
            fault: AtomicBool::new(false),
            missing_b: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            expired: AtomicBool::new(false),
            oracle_cold: AtomicBool::new(false),
            maple_legacy: AtomicBool::new(false),
            morpho_idle: AtomicBool::new(false),
            receipt_state: AtomicUsize::new(0),
            bad_log: AtomicBool::new(false),
            unknown_receipt: AtomicBool::new(false),
            unknown_gauge: AtomicBool::new(false),
            reorg: AtomicBool::new(false),
            simulations: AtomicUsize::new(0),
            receipt_reads: AtomicUsize::new(0),
            logs: AtomicUsize::new(0),
            empty: AtomicBool::new(false),
            emit_position: AtomicBool::new(false),
            single_block_logs: AtomicBool::new(false),
            gauge_reads: AtomicUsize::new(0),
            convex_reads: AtomicUsize::new(0),
            pendle_reads: AtomicUsize::new(0),
            indexed: AtomicBool::new(false),
            index_empty: AtomicBool::new(false),
            index_bad: AtomicBool::new(false),
            index_calls: AtomicUsize::new(0),
            reward_token_reads: AtomicUsize::new(0),
            large_catalog: AtomicBool::new(false),
            index_outage: AtomicBool::new(false),
            empty_convex_catalog: AtomicBool::new(false),
            unused_reads: AtomicUsize::new(0),
            curve_hint_down: AtomicBool::new(false),
            unrelated_stake: AtomicBool::new(false),
            convex_deposit_only: AtomicBool::new(false),
            convex_stake_reads: AtomicUsize::new(0),
            omit_vault_receipts: AtomicBool::new(false),
            vault_share_reads: AtomicUsize::new(0),
        });
        let tokens:Vec<_>=[A,B,MV1,MV2,FT,LP,META,GAUGE,DEPOSIT,PT,YT,SY_TOKEN,MARKET,SP_USDC,ST_USDS,MAPLES[0],curve::CRV].into_iter().map(|address|json!({"chainId":1,"address":address,"symbol":if address==A {"AAA"}else if address==B {"BBB"}else{"RECEIPT"},"decimals":0})).collect();
        let observed = state.clone();
        Mock::given(method("GET"))
            .and(path("/tokens"))
            .respond_with(move |_: &Request| {
                let tokens: Vec<_> = tokens
                    .iter()
                    .filter(|t| {
                        !(observed.indexed.load(Ordering::SeqCst)
                            && observed.mode == Mode::Pendle
                            && [PT, YT, SY_TOKEN, MARKET].contains(&t["address"].as_str().unwrap()))
                    })
                    .cloned()
                    .collect();
                ResponseTemplate::new(200).set_body_json(json!({"tokens":tokens}))
            })
            .expect(1)
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("GET"))
            .and(path_regex("^/prices/current/"))
            .respond_with(move |_: &Request| {
                let now = Timestamp::now().as_second();
                let mut coins = serde_json::Map::new();
                coins.insert(
                    "coingecko:ethereum".into(),
                    json!({"price":2000,"confidence":0.99,"timestamp":now}),
                );
                coins.insert(
                    format!("ethereum:{A}"),
                    json!({"price":2,"decimals":0,"confidence":0.99,"timestamp":now}),
                );
                coins.insert(
                    format!("ethereum:{}", curve::CRV),
                    json!({"price":1,"decimals":0,"confidence":0.99,"timestamp":now}),
                );
                if !observed.missing_b.load(Ordering::SeqCst) {
                    coins.insert(
                        format!("ethereum:{B}"),
                        json!({"price":1,"decimals":0,"confidence":0.99,"timestamp":now}),
                    );
                }
                ResponseTemplate::new(200).set_body_json(json!({"coins":coins}))
            })
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path("/curve")).respond_with(move|_: &Request| {
            let mut pools = vec![
                json!({"address":CPOOL,"lpTokenAddress":LP,"gaugeAddress":if mode==Mode::Curve {Some(GAUGE)}else{None},"name":"Base pool","coinsAddresses":[A,B],"usdTotal":999999999}),
                json!({"address":MPOOL,"lpTokenAddress":META,"name":"Metapool","coinsAddresses":[LP,A],"usdTotal":999999999})
            ];
            if observed.large_catalog.load(Ordering::SeqCst) {
                pools.extend((0..600).map(|i| json!({"address":format!("0x98{i:038x}"),"lpTokenAddress":format!("0x99{i:038x}"),"gaugeAddress":format!("0x99{:038x}",i+1000),"name":"Unrelated pool","coinsAddresses":[A,B]})));
            }
            ResponseTemplate::new(200).set_body_json(json!({"success":true,"data":{"poolData":pools}}))
        }).up_to_n_times(1).mount(&server).await;
        Mock::given(method("GET")).and(path("/pendle")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"total":1,"results":[{"chainId":1,"address":MARKET,"pt":format!("1-{PT}"),"yt":format!("1-{YT}"),"sy":format!("1-{SY_TOKEN}"),"name":"AAA Yield","rewardTokens":[format!("1-{B}")],"details":{"totalTvl":999999999}}]}))).expect(if mode==Mode::Pendle {1}else{0}).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path(format!("/pendle-users/{OWNER}"))).respond_with(move |r: &Request| {
            observed.index_calls.fetch_add(1, Ordering::SeqCst);
            if observed.index_outage.load(Ordering::SeqCst) {return ResponseTemplate::new(500);}
            assert!(r.url.query_pairs().any(|(k,v)| k == "filterUsd" && v == "0"));

            if observed.index_bad.load(Ordering::SeqCst) { return ResponseTemplate::new(200).set_body_json(json!({"positions":[{"chainId":1,"errorMessage":"Index unavailable"}]})); }
            if observed.index_empty.load(Ordering::SeqCst) { return ResponseTemplate::new(200).set_body_json(json!({"positions":[]})); }
            let position = json!({"marketId":format!("1-{MARKET}"),"pt":{"balance":"999999999999999999999"},"usd":9999999999_u64});
            let closed = observed.closed.load(Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(json!({"positions":[{"chainId":1,"totalOpen":if closed {0}else{1},"totalClosed":if closed {1}else{0},"totalSy":0,"openPositions":if closed {vec![]}else{vec![position.clone()]},"closedPositions":if closed {vec![position]}else{vec![]},"syPositions":[],"updatedAt":Timestamp::now().to_string()}]}))
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("GET"))
            .and(path(format!("/curve-users/{OWNER}/positions")))
            .respond_with(move |_: &Request| {
                if observed.curve_hint_down.load(Ordering::SeqCst) {
                    return ResponseTemplate::new(500);
                }
                ResponseTemplate::new(200).set_body_json(json!({"chain":"ethereum","positions":[]}))
            })
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path("/history")).and(wiremock::matchers::query_param("module", "account"))
            .respond_with(move |_: &Request| {
                if observed.index_outage.load(Ordering::SeqCst) {return ResponseTemplate::new(500);}
                let mut tokens = if observed.empty.load(Ordering::SeqCst) || observed.omit_vault_receipts.load(Ordering::SeqCst) {vec![]} else {
                    let addresses = match observed.mode {
                        Mode::Curve => vec![LP,META], Mode::Convex => vec![DEPOSIT], Mode::Pendle => vec![PT,YT,SY_TOKEN,MARKET], Mode::Spark=>vec![SP_USDC,ST_USDS], Mode::Maple=>MAPLES.to_vec(), Mode::Fluid=>vec![FT], _=>vec![]
                    };
                    addresses.into_iter().map(|address|json!({"TokenAddress":address,"TokenQuantity":"999999999999999999999"})).collect()
                };
                tokens.extend([A,B].into_iter().map(|address|json!({"TokenAddress":address})));
                ResponseTemplate::new(200).set_body_json(json!({"status":"1","message":"OK","result":tokens}))
            }).mount(&server).await;
        Mock::given(method("GET"))
            .and(path("/history"))
            .and(wiremock::matchers::query_param("module", "logs"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path("/convex")).respond_with(move|_: &Request| {
            if observed.index_outage.load(Ordering::SeqCst) {return ResponseTemplate::new(500);}
            let mut pools=if observed.empty_convex_catalog.load(Ordering::SeqCst) {vec![]} else {vec![json!({"lpTokenAddress":LP,"convexPoolData":{"id":0,"token":DEPOSIT,"crvRewards":REWARDS}})]};
            if observed.large_catalog.load(Ordering::SeqCst) {
                pools.extend((100..700).map(|i|json!({"lpTokenAddress":format!("0x99{i:038x}"),"convexPoolData":{"id":i,"token":format!("0x99{:038x}",i+1000),"crvRewards":format!("0x99{:038x}",i+2000)}})));
            }
            ResponseTemplate::new(200).set_body_json(json!({"pools":pools}))
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("POST")).and(path("/morpho")).respond_with(move|_:&Request| {
            ResponseTemplate::new(200).set_body_json(json!({"data":{"userByAddress":{"address":OWNER,"marketPositions":[{"market":{"marketId":format!("{:#x}",market_id(observed.morpho_idle.load(Ordering::SeqCst)))}}],"vaultPositions":[{"vault":{"address":MV1,"listed":true}}],"vaultV2Positions":[{"vault":{"address":MV2,"listed":true}}]}},"apiUsd":if observed.closed.load(Ordering::SeqCst){0}else{999999999}}))
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("POST"))
            .and(path("/rpc"))
            .respond_with(move |r: &Request| rpc(r, &observed))
            .mount(&server)
            .await;
        Self { server, state }
    }
    fn adapter(&self, ignore_b: bool) -> Ethereum {
        let url = self.server.uri();
        let mode = self.state.mode;
        let mut config: Config = toml::from_str(&format!(
            r#"[[wallets]]
label="Extended"
address="{OWNER}"
chains = ["ethereum"]


[chains.ethereum]
rpc_url="{url}/rpc"
multicall_batch_size=9
[chains.ethereum.tokens]
registry_url="{url}/tokens"
[chains.ethereum.prices]
api_url="{url}"
[chains.ethereum.protocols]
aave=false
compound_v3=false
uniswap_v3=false
uniswap_v4=false
morpho={morpho}
spark={spark}
maple={maple}
fluid={fluid}
pendle={pendle}
curve={curve}
convex={convex}
morpho_api_url="{url}/morpho"
curve_api_url="{url}/curve"
pendle_api_url="{url}/pendle"
curve_positions_api_url="{url}/curve-users"
pendle_positions_api_url="{url}/pendle-users"
convex_api_url="{url}/convex"
routescan_api_url="{url}/history"
"#,
            morpho = mode == Mode::Morpho,
            spark = mode == Mode::Spark,
            maple = mode == Mode::Maple,
            fluid = mode == Mode::Fluid,
            pendle = mode == Mode::Pendle,
            curve = mode == Mode::Curve,
            convex = mode == Mode::Convex
        ))
        .unwrap();
        if ignore_b {
            config.tokens.ignore.push(B.into());
        }
        let ChainSettings::Ethereum(chain) = &config.chains["ethereum"] else {
            unreachable!()
        };
        Ethereum::new(chain.clone(), config.tokens).unwrap()
    }
}

fn rpc(request: &Request, state: &State) -> ResponseTemplate {
    let body: Value = request.body_json().unwrap();
    let p = &body["params"];
    let result = match body["method"].as_str().unwrap() {
        "eth_chainId" => json!("0x1"),
        "eth_getBlockByNumber" => {
            let n =
                u64::from_str_radix(p[0].as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
            let hash = if n == 300 && state.reorg.load(Ordering::SeqCst) {
                999
            } else {
                n
            };
            json!({"number":format!("0x{n:x}"),"hash":format!("0x{hash:064x}"),"timestamp":format!("0x{:x}",Timestamp::now().as_second())})
        }
        "eth_getLogs" => {
            state.logs.fetch_add(1, Ordering::SeqCst);
            if state.single_block_logs.load(Ordering::SeqCst)
                && p[0]["fromBlock"] != p[0]["toBlock"]
            {
                return ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,"error":{"code":-32701,"message":"Specify an address for multi-block queries"}}));
            }
            if state.emit_position.load(Ordering::SeqCst) {
                let n = u64::from_str_radix(
                    p[0]["toBlock"].as_str().unwrap().trim_start_matches("0x"),
                    16,
                )
                .unwrap();
                let (contract, event) = if state.mode == Mode::Curve {
                    (GAUGE, "Deposit(address,uint256)")
                } else if state.unrelated_stake.load(Ordering::SeqCst) {
                    (EXTRA, "Staked(address,uint256)")
                } else {
                    (REWARDS, "Staked(address,uint256)")
                };
                let mut logs = vec![];
                if state.mode != Mode::Pendle {
                    logs.push(json!({"address":contract,"blockNumber":format!("0x{n:x}"),"blockHash":format!("0x{n:064x}"),"removed":false,"topics":[format!("{:#x}",keccak256(event)),format!("{:#x}",addr(OWNER).into_word())]}));
                }
                let receipts = if state.mode == Mode::Curve {
                    vec![LP, META]
                } else if state.mode == Mode::Pendle {
                    vec![PT, YT, SY_TOKEN, MARKET]
                } else {
                    vec![]
                };
                for token in receipts {
                    logs.push(json!({"address":token,"blockNumber":format!("0x{n:x}"),"blockHash":format!("0x{n:064x}"),"removed":false,"topics":[format!("{:#x}",keccak256("Transfer(address,address,uint256)")),format!("{:#x}",Address::ZERO.into_word()),format!("{:#x}",addr(OWNER).into_word())]}));
                }
                json!(logs)
            } else if state.receipt_state.load(Ordering::SeqCst) == 2 {
                let n = u64::from_str_radix(
                    p[0]["toBlock"].as_str().unwrap().trim_start_matches("0x"),
                    16,
                )
                .unwrap();
                let hash = if state.bad_log.load(Ordering::SeqCst) {
                    999
                } else {
                    n
                };
                json!([{"address":META,"blockNumber":format!("0x{n:x}"),"blockHash":format!("0x{hash:064x}"),"removed":false,"topics":[format!("{:#x}",keccak256("Transfer(address,address,uint256)")),format!("{:#x}",Address::ZERO.into_word()),format!("{:#x}",addr(OWNER).into_word())]}])
            } else {
                json!([])
            }
        }
        "eth_call" => {
            assert_eq!(p[0]["to"], MULTICALL);
            assert_eq!(p[1]["requireCanonical"], true);
            let block = u64::from_str_radix(
                p[1]["blockHash"].as_str().unwrap().trim_start_matches("0x"),
                16,
            )
            .unwrap();
            let batch = Multicall3::aggregate3Call::abi_decode_validate(
                &hex::decode(p[0]["data"].as_str().unwrap()).unwrap(),
            )
            .unwrap();
            assert!(batch.calls.len() <= 11);
            let isolated = batch
                .calls
                .iter()
                .any(|c| format!("{:#x}", c.target) == pendle::ROUTER_STATIC);
            if isolated {
                assert_eq!(
                    batch.calls.len(),
                    3,
                    "Stateful lens reads must have an isolated eth_call"
                );
                state.simulations.fetch_add(1, Ordering::SeqCst);
            }
            let mut results = Vec::new();
            for c in batch.calls {
                let target = format!("{:#x}", c.target);
                let selector = &c.callData[..4];
                let mut success = true;
                let data = if target == MULTICALL {
                    if selector == Multicall3::getChainIdCall::SELECTOR {
                        enc::<Multicall3::getChainIdCall>(U256::from(1))
                    } else if selector == Multicall3::getBlockNumberCall::SELECTOR {
                        enc::<Multicall3::getBlockNumberCall>(U256::from(block))
                    } else {
                        enc::<Multicall3::getEthBalanceCall>(U256::from(
                            2_000_000_000_000_000_000_u64,
                        ))
                    }
                } else {
                    response(&target, selector, &c.callData, state, &mut success)
                };
                if !success {
                    assert!(
                        c.allowFailure || state.fault.load(Ordering::SeqCst),
                        "Unexpected failed required read to {target}"
                    );
                }
                results.push(CallResult {
                    success,
                    returnData: data.into(),
                });
            }
            json!(hex::encode_prefixed(
                Multicall3::aggregate3Call::abi_encode_returns(&results)
            ))
        }
        _ => panic!("Unexpected RPC method {}", body["method"]),
    };
    ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result}))
}

fn balance(target: &str, state: &State) -> u64 {
    if target == A {
        return 10;
    }
    if target == B {
        return 20;
    }
    if state.omit_vault_receipts.load(Ordering::SeqCst)
        && (MAPLES.contains(&target) || target == FT || target == SP_USDC || target == ST_USDS)
    {
        return 0;
    }
    if state.closed.load(Ordering::SeqCst) || state.empty.load(Ordering::SeqCst) {
        return 0;
    }
    match (state.mode, target) {
        (Mode::Morpho, MV1) => 100,
        (Mode::Morpho, MV2) => 50,
        (Mode::Spark, SP_USDC) => 100,
        (Mode::Spark, ST_USDS) => 10,
        (Mode::Maple, t) if t == MAPLES[0] => 100,
        (Mode::Fluid, FT) => 100,
        (Mode::Fluid, fluid::VAULT_FACTORY) => 1,
        (Mode::Pendle, PT) => 100,
        (Mode::Pendle, YT) => 50,
        (Mode::Pendle, MARKET) => 10,
        (Mode::Pendle, SY_TOKEN) => 5,
        (Mode::Curve, LP) => 100,
        (Mode::Curve, META) => {
            if state.receipt_state.load(Ordering::SeqCst) == 1 {
                0
            } else {
                10
            }
        }
        (Mode::Curve, GAUGE) => 50,
        (Mode::Convex, DEPOSIT) => 20,
        (Mode::Convex, REWARDS) => {
            if state.convex_deposit_only.load(Ordering::SeqCst) {
                0
            } else {
                30
            }
        }
        _ => 0,
    }
}

fn morpho_response(target: &str, selector: &[u8], data: &[u8], state: &State) -> Vec<u8> {
    let idle = state.morpho_idle.load(Ordering::SeqCst);
    // Independent deployment fixture: a valid selector sent to an empty/wrong
    // address must not receive canonical Morpho state.
    if [
        Blue::feeRecipientCall::SELECTOR,
        Blue::idToMarketParamsCall::SELECTOR,
        Blue::marketCall::SELECTOR,
        Blue::positionCall::SELECTOR,
    ]
    .iter()
    .any(|expected| selector == expected)
        && target != "0xbbbbbbbbbb9cc5e90e3b3af64bdaf62c37eeffcb"
    {
        return Vec::new();
    }
    if selector == FactoryV1::isMetaMorphoCall::SELECTOR {
        let vault = FactoryV1::isMetaMorphoCall::abi_decode_validate(data)
            .unwrap()
            .vault;
        return enc::<FactoryV1::isMetaMorphoCall>(
            target == morpho::VAULT_V1_LEGACY_FACTORY
                && vault == addr(MV1)
                && !state.fault.load(Ordering::SeqCst),
        );
    }
    if selector == FactoryV2::isVaultV2Call::SELECTOR {
        let vault = FactoryV2::isVaultV2Call::abi_decode_validate(data)
            .unwrap()
            .vault;
        return enc::<FactoryV2::isVaultV2Call>(
            vault == addr(MV2) && !state.fault.load(Ordering::SeqCst),
        );
    }
    if selector == Blue::feeRecipientCall::SELECTOR {
        return enc::<Blue::feeRecipientCall>(Address::repeat_byte(9));
    }
    if selector == Blue::idToMarketParamsCall::SELECTOR {
        return enc::<Blue::idToMarketParamsCall>(params(idle));
    }
    if selector == Blue::marketCall::SELECTOR {
        return enc::<Blue::marketCall>(MarketState {
            totalSupplyAssets: 999,
            totalSupplyShares: 9_000_000,
            totalBorrowAssets: if idle { 0 } else { 499 },
            totalBorrowShares: if idle { 0 } else { 4_000_000 },
            lastUpdate: (Timestamp::now().as_second() - 10) as u128,
            fee: 100_000_000_000_000_000,
        });
    }
    if selector == Irm::borrowRateViewCall::SELECTOR {
        return enc::<Irm::borrowRateViewCall>(U256::ZERO);
    }
    if selector == Blue::positionCall::SELECTOR {
        let closed = state.closed.load(Ordering::SeqCst);
        return enc::<Blue::positionCall>(Blue::positionReturn {
            supplyShares: U256::from(if closed { 0 } else { 2_000_000 }),
            borrowShares: if closed || idle { 0 } else { 1_000_000 },
            collateral: if closed || idle { 0 } else { 100 },
        });
    }
    panic!("Unexpected Morpho call {target} {}", hex::encode(selector))
}

fn spark_response(target: &str, selector: &[u8], state: &State) -> Vec<u8> {
    if selector == SparkIntents::withdrawRequestsCall::SELECTOR {
        return enc::<SparkIntents::withdrawRequestsCall>(SparkIntents::withdrawRequestsReturn {
            requestId: U256::from(1),
            shares: U256::from(80),
            recipient: addr(OWNER),
            deadline: U256::from(Timestamp::now().as_second() as u64 + 600),
        });
    }
    let market = &aave::MARKETS[4];
    if target == market.provider {
        if selector == DataProvider::ADDRESSES_PROVIDERCall::SELECTOR {
            return enc::<DataProvider::ADDRESSES_PROVIDERCall>(
                if state.fault.load(Ordering::SeqCst) {
                    Address::ZERO
                } else {
                    addr(market.addresses_provider)
                },
            );
        }
        if selector == DataProvider::getAllATokensCall::SELECTOR {
            return enc::<DataProvider::getAllATokensCall>(vec![ReserveToken {
                symbol: "aAAA".into(),
                tokenAddress: addr(MV1),
            }]);
        }
        if selector == DataProvider::getAllReservesTokensCall::SELECTOR {
            return enc::<DataProvider::getAllReservesTokensCall>(vec![ReserveToken {
                symbol: "AAA".into(),
                tokenAddress: addr(A),
            }]);
        }
        if selector == DataProvider::getReserveTokensAddressesCall::SELECTOR {
            return enc::<DataProvider::getReserveTokensAddressesCall>(
                DataProvider::getReserveTokensAddressesReturn {
                    aTokenAddress: addr(MV1),
                    stableDebtTokenAddress: Address::ZERO,
                    variableDebtTokenAddress: Address::repeat_byte(9),
                },
            );
        }
        return enc::<DataProvider::getUserReserveDataCall>(
            DataProvider::getUserReserveDataReturn {
                currentATokenBalance: U256::from(50),
                currentStableDebt: U256::ZERO,
                currentVariableDebt: U256::from(5),
                principalStableDebt: U256::ZERO,
                scaledVariableDebt: U256::ZERO,
                stableBorrowRate: U256::ZERO,
                liquidityRate: U256::ZERO,
                stableRateLastUpdated: Default::default(),
                usageAsCollateralEnabled: true,
            },
        );
    }
    if target == market.pool {
        if selector == LendingPool::getUserConfigurationCall::SELECTOR {
            return enc::<LendingPool::getUserConfigurationCall>(U256::from(3));
        }
        if selector == LendingPool::getReserveAddressByIdCall::SELECTOR {
            return enc::<LendingPool::getReserveAddressByIdCall>(addr(A));
        }
        return enc::<LendingPool::getUserAccountDataCall>(LendingPool::getUserAccountDataReturn {
            totalCollateralBase: U256::from(100),
            totalDebtBase: U256::from(10),
            availableBorrowsBase: U256::from(65),
            currentLiquidationThreshold: U256::from(8000),
            ltv: U256::from(7500),
            healthFactor: U256::from(2_000_000_000_000_000_000_u64),
        });
    }
    panic!("Unexpected Spark call {target}")
}

fn maple_response(target: &str, selector: &[u8], state: &State) -> Vec<u8> {
    if selector == Vault::managerCall::SELECTOR {
        let index = MAPLES.iter().position(|v| *v == target).unwrap();
        return enc::<Vault::managerCall>(Address::repeat_byte(0x81 + index as u8));
    }
    if selector == MapleManager::withdrawalManagerCall::SELECTOR {
        let index = (0..3)
            .find(|i| {
                Address::repeat_byte(0x81 + *i)
                    .to_string()
                    .eq_ignore_ascii_case(target)
            })
            .unwrap();
        return enc::<MapleManager::withdrawalManagerCall>(Address::repeat_byte(0x91 + index));
    }
    let index = (0..3)
        .find(|i| {
            Address::repeat_byte(0x91 + *i)
                .to_string()
                .eq_ignore_ascii_case(target)
        })
        .unwrap();
    if selector == MapleQueue::poolCall::SELECTOR {
        return enc::<MapleQueue::poolCall>(if state.fault.load(Ordering::SeqCst) {
            addr(B)
        } else {
            addr(MAPLES[index as usize])
        });
    }
    if selector == MapleQueue::userEscrowedSharesCall::SELECTOR {
        return enc::<MapleQueue::userEscrowedSharesCall>(U256::from(if index == 0 {
            50
        } else {
            0
        }));
    }
    enc::<MapleQueue::manualSharesAvailableCall>(U256::from(if index == 0 { 20 } else { 0 }))
}

fn fluid_response(target: &str, selector: &[u8], state: &State) -> Vec<u8> {
    if selector == LendingResolver::getAllFTokensCall::SELECTOR {
        return enc::<LendingResolver::getAllFTokensCall>(vec![addr(FT)]);
    }
    if selector == VaultResolver::FACTORYCall::SELECTOR {
        return enc::<VaultResolver::FACTORYCall>(addr(fluid::VAULT_FACTORY));
    }
    if selector == DexResolver::getAllDexAddressesCall::SELECTOR {
        return enc::<DexResolver::getAllDexAddressesCall>(vec![addr(DEX)]);
    }
    if selector == VaultResolver::positionsByUserCall::SELECTOR {
        if state.closed.load(Ordering::SeqCst) {
            return enc::<VaultResolver::positionsByUserCall>(
                VaultResolver::positionsByUserReturn {
                    userPositions_: vec![],
                    vaultsData_: vec![],
                },
            );
        }
        let position = VaultUserPosition {
            nftId: U256::from(1),
            owner: if state.fault.load(Ordering::SeqCst) {
                addr(B)
            } else {
                addr(OWNER)
            },
            supply: U256::from(100),
            borrow: U256::from(10),
            ..Default::default()
        };
        let vault = VaultVaultEntireData {
            vault: addr(FVAULT),
            isSmartCol: true,
            isSmartDebt: true,
            constantVariables: VaultConstantViews {
                factory: addr(fluid::VAULT_FACTORY),
                supply: addr(DEX),
                borrow: addr(DEX),
                vaultId: U256::from(1),
                ..Default::default()
            },
            configs: VaultConfigs {
                liquidationThreshold: 8000,
                ..Default::default()
            },
            ..Default::default()
        };
        return enc::<VaultResolver::positionsByUserCall>(VaultResolver::positionsByUserReturn {
            userPositions_: vec![position],
            vaultsData_: vec![vault],
        });
    }
    if selector == DexResolver::getUserSupplyDataRawCall::SELECTOR {
        return enc::<DexResolver::getUserSupplyDataRawCall>(U256::from(
            if state.closed.load(Ordering::SeqCst) {
                0
            } else {
                (20 << 9) | 1
            },
        ));
    }
    if selector == DexResolver::getUserBorrowDataRawCall::SELECTOR {
        return enc::<DexResolver::getUserBorrowDataRawCall>(U256::from(
            if state.closed.load(Ordering::SeqCst) {
                0
            } else {
                (5 << 9) | 1
            },
        ));
    }
    if selector == DexResolver::getDexStateCall::SELECTOR {
        return enc::<DexResolver::getDexStateCall>(DexDexState {
            totalSupplyShares: U256::from(1000),
            totalBorrowShares: U256::from(1000),
            token0PerSupplyShare: U256::from(2_000_000_000_000_000_000_u64),
            token1PerSupplyShare: U256::from(1_000_000_000_000_000_000_u64),
            token0PerBorrowShare: U256::from(3_000_000_000_000_000_000_u64),
            token1PerBorrowShare: U256::from(4_000_000_000_000_000_000_u64),
            ..Default::default()
        });
    }
    if selector == DexTokens::getPoolTokensCall::SELECTOR {
        return enc::<DexTokens::getPoolTokensCall>(DexTokens::getPoolTokensReturn {
            token0_: addr(A),
            token1_: addr(B),
        });
    }
    panic!("Unexpected Fluid call {target} {}", hex::encode(selector))
}

fn pendle_response(target: &str, selector: &[u8], state: &State) -> Vec<u8> {
    let wad = U256::from(1_000_000_000_000_000_000_u64);
    if selector == YieldToken::userInterestCall::SELECTOR {
        return enc::<YieldToken::userInterestCall>(YieldToken::userInterestReturn {
            lastPYIndex: 0,
            accruedInterest: if state.empty.load(Ordering::SeqCst) {
                0
            } else {
                3
            },
        });
    }
    if selector == Market::userRewardCall::SELECTOR {
        return enc::<Market::userRewardCall>(Market::userRewardReturn {
            index: 0,
            accrued: if state.empty.load(Ordering::SeqCst) {
                0
            } else {
                6
            },
        });
    }
    if selector == Market::factoryCall::SELECTOR {
        return enc::<Market::factoryCall>(if state.fault.load(Ordering::SeqCst) {
            Address::ZERO
        } else {
            addr(pendle::FACTORIES[0])
        });
    }
    if selector == Market::readTokensCall::SELECTOR {
        return enc::<Market::readTokensCall>(Market::readTokensReturn {
            sy: addr(SY_TOKEN),
            pt: addr(PT),
            yt: addr(YT),
        });
    }
    if selector == Market::expiryCall::SELECTOR {
        return enc::<Market::expiryCall>(U256::from(
            (Timestamp::now().as_second()
                + if state.expired.load(Ordering::SeqCst) {
                    -100
                } else {
                    3600
                }) as u64,
        ));
    }
    if selector == pendle::Factory::isValidMarketCall::SELECTOR {
        return enc::<pendle::Factory::isValidMarketCall>(true);
    }
    if selector == SY::assetInfoCall::SELECTOR {
        return enc::<SY::assetInfoCall>(SY::assetInfoReturn {
            assetType: 0,
            assetAddress: addr(A),
            assetDecimals: 0,
        });
    }
    if selector == SY::exchangeRateCall::SELECTOR {
        return enc::<SY::exchangeRateCall>(wad * U256::from(2));
    }
    if selector == SY::accruedRewardsCall::SELECTOR {
        return enc::<SY::accruedRewardsCall>(vec![U256::from(
            if state.empty.load(Ordering::SeqCst) {
                0
            } else {
                2
            },
        )]);
    }
    if selector == Oracle::getOracleStateCall::SELECTOR {
        return enc::<Oracle::getOracleStateCall>(Oracle::getOracleStateReturn {
            increaseCardinalityRequired: state.oracle_cold.load(Ordering::SeqCst),
            cardinalityRequired: 1,
            oldestObservationSatisfied: !state.oracle_cold.load(Ordering::SeqCst),
        });
    }
    if selector == Oracle::getPtToAssetRateCall::SELECTOR {
        return enc::<Oracle::getPtToAssetRateCall>(if state.expired.load(Ordering::SeqCst) {
            wad
        } else {
            wad * U256::from(8) / U256::from(10)
        });
    }
    if selector == Oracle::getYtToAssetRateCall::SELECTOR {
        return enc::<Oracle::getYtToAssetRateCall>(if state.expired.load(Ordering::SeqCst) {
            U256::ZERO
        } else {
            wad / U256::from(5)
        });
    }
    if selector == Oracle::getLpToAssetRateCall::SELECTOR {
        return enc::<Oracle::getLpToAssetRateCall>(wad * U256::from(3));
    }
    if selector == Static::getUserPYInfoCall::SELECTOR {
        return enc::<Static::getUserPYInfoCall>(UserPYInfo {
            ptBalance: TokenAmount {
                token: addr(PT),
                amount: U256::from(777),
            },
            ytBalance: TokenAmount {
                token: addr(YT),
                amount: U256::from(777),
            },
            unclaimedInterest: TokenAmount {
                token: addr(SY_TOKEN),
                amount: U256::from(3),
            },
            unclaimedRewards: vec![TokenAmount {
                token: addr(B),
                amount: U256::from(4),
            }],
        });
    }
    if selector == Static::getUserMarketInfoCall::SELECTOR {
        return enc::<Static::getUserMarketInfoCall>(UserMarketInfo {
            lpBalance: TokenAmount {
                token: addr(MARKET),
                amount: U256::from(777),
            },
            ptBalance: TokenAmount {
                token: addr(PT),
                amount: U256::from(777),
            },
            syBalance: TokenAmount {
                token: addr(SY_TOKEN),
                amount: U256::from(777),
            },
            unclaimedRewards: vec![TokenAmount {
                token: addr(B),
                amount: U256::from(6),
            }],
        });
    }
    if selector == Static::getUserSYInfoCall::SELECTOR {
        return enc::<Static::getUserSYInfoCall>(UserSYInfo {
            syBalance: TokenAmount {
                token: addr(SY_TOKEN),
                amount: U256::from(777),
            },
            unclaimedRewards: vec![TokenAmount {
                token: addr(B),
                amount: U256::from(2),
            }],
        });
    }
    panic!("Unexpected Pendle call {target} {}", hex::encode(selector))
}

fn curve_response(
    target: &str,
    selector: &[u8],
    data: &[u8],
    state: &State,
    success: &mut bool,
) -> Vec<u8> {
    if selector == Booster::poolLengthCall::SELECTOR {
        return enc::<Booster::poolLengthCall>(U256::from(1));
    }
    if selector == Booster::poolInfoCall::SELECTOR {
        let pid = Booster::poolInfoCall::abi_decode_validate(data)
            .unwrap()
            .pid;
        if pid != U256::ZERO {
            state.unused_reads.fetch_add(1, Ordering::SeqCst);
        }
        return enc::<Booster::poolInfoCall>(Booster::poolInfoReturn {
            lptoken: addr(LP),
            token: addr(DEPOSIT),
            gauge: addr(GAUGE),
            crvRewards: addr(REWARDS),
            stash: Address::ZERO,
            shutdown: false,
        });
    }
    if selector == RewardPool::extraRewardsLengthCall::SELECTOR {
        return enc::<RewardPool::extraRewardsLengthCall>(U256::from(1));
    }
    if selector == RewardPool::extraRewardsCall::SELECTOR {
        return enc::<RewardPool::extraRewardsCall>(addr(EXTRA));
    }
    if selector == RewardPool::rewardTokenCall::SELECTOR {
        return enc::<RewardPool::rewardTokenCall>(addr(B));
    }
    if selector == RewardPool::earnedCall::SELECTOR {
        *success = !state.fault.load(Ordering::SeqCst);
        return enc::<RewardPool::earnedCall>(U256::from(if state.empty.load(Ordering::SeqCst) {
            0
        } else if target == REWARDS {
            8
        } else {
            9
        }));
    }
    if selector == Pool::totalSupplyCall::SELECTOR {
        return enc::<Pool::totalSupplyCall>(U256::from(if target == LP { 1000 } else { 100 }));
    }
    if selector == Pool::coinsCall::SELECTOR {
        let i = Pool::coinsCall::abi_decode_validate(data)
            .unwrap()
            .i
            .to::<usize>();
        let mint = if state.fault.load(Ordering::SeqCst) {
            B
        } else if target == CPOOL {
            if i == 0 { A } else { B }
        } else if i == 0 {
            LP
        } else {
            A
        };
        return enc::<Pool::coinsCall>(addr(mint));
    }
    if selector == Pool::balancesCall::SELECTOR {
        let i = Pool::balancesCall::abi_decode_validate(data)
            .unwrap()
            .i
            .to::<usize>();
        return enc::<Pool::balancesCall>(U256::from(if target == CPOOL {
            if i == 0 { 1000 } else { 2000 }
        } else if i == 0 {
            500
        } else {
            100
        }));
    }
    if selector == LegacyPool::coinsCall::SELECTOR || selector == LegacyPool::balancesCall::SELECTOR
    {
        *success = false;
        return vec![];
    }
    if selector == Gauge::claimable_tokensCall::SELECTOR {
        return enc::<Gauge::claimable_tokensCall>(U256::from(
            if state.empty.load(Ordering::SeqCst) {
                0
            } else {
                5
            },
        ));
    }
    if selector == Gauge::reward_countCall::SELECTOR {
        return enc::<Gauge::reward_countCall>(U256::from(1));
    }
    if selector == Gauge::reward_tokensCall::SELECTOR {
        return enc::<Gauge::reward_tokensCall>(addr(B));
    }
    if selector == Gauge::claimable_rewardCall::SELECTOR {
        return enc::<Gauge::claimable_rewardCall>(U256::from(
            if state.empty.load(Ordering::SeqCst) {
                0
            } else {
                7
            },
        ));
    }
    panic!(
        "Unexpected Curve/Convex call {target} {}",
        hex::encode(selector)
    )
}

fn response(
    target: &str,
    selector: &[u8],
    data: &[u8],
    state: &State,
    success: &mut bool,
) -> Vec<u8> {
    if target.starts_with("0x990000") {
        state.unused_reads.fetch_add(1, Ordering::SeqCst);
    }
    if target == GAUGE
        && selector != ERC20::balanceOfCall::SELECTOR
        && selector != ERC20::decimalsCall::SELECTOR
        && selector != ERC20::symbolCall::SELECTOR
    {
        state.gauge_reads.fetch_add(1, Ordering::SeqCst);
    }
    if (target == REWARDS || target == EXTRA)
        && (selector == RewardPool::earnedCall::SELECTOR
            || selector == RewardPool::extraRewardsLengthCall::SELECTOR)
    {
        state.convex_reads.fetch_add(1, Ordering::SeqCst);
    }
    if selector == YieldToken::userInterestCall::SELECTOR
        || selector == Market::userRewardCall::SELECTOR
        || selector == SY::accruedRewardsCall::SELECTOR
    {
        state.pendle_reads.fetch_add(1, Ordering::SeqCst);
    }
    if selector == RewardPool::rewardTokenCall::SELECTOR {
        state.reward_token_reads.fetch_add(1, Ordering::SeqCst);
    }
    if selector == ERC20::balanceOfCall::SELECTOR {
        if target == REWARDS {
            state.convex_stake_reads.fetch_add(1, Ordering::SeqCst);
        }
        if MAPLES.contains(&target) || target == FT {
            state.vault_share_reads.fetch_add(1, Ordering::SeqCst);
        }
        if (target == META && state.unknown_receipt.load(Ordering::SeqCst))
            || (target == GAUGE && state.unknown_gauge.load(Ordering::SeqCst))
        {
            *success = false;
            return Vec::new();
        }
        state.receipt_reads.fetch_add(1, Ordering::SeqCst);
        return enc::<ERC20::balanceOfCall>(U256::from(balance(target, state)));
    }
    if selector == ERC20::decimalsCall::SELECTOR {
        return enc::<ERC20::decimalsCall>(0);
    }
    if selector == ERC20::symbolCall::SELECTOR {
        return enc::<ERC20::symbolCall>(
            if target == A {
                "AAA"
            } else if target == B {
                "BBB"
            } else {
                "RECEIPT"
            }
            .into(),
        );
    }
    if selector == Vault::assetCall::SELECTOR {
        return enc::<Vault::assetCall>(addr(A));
    }
    if selector == Vault::convertToAssetsCall::SELECTOR {
        let shares = Vault::convertToAssetsCall::abi_decode_validate(data)
            .unwrap()
            .shares;
        return enc::<Vault::convertToAssetsCall>(shares * U256::from(2));
    }
    if selector == Vault::convertToExitAssetsCall::SELECTOR {
        if state.maple_legacy.load(Ordering::SeqCst) {
            *success = false;
            return Vec::new();
        }
        let shares = Vault::convertToExitAssetsCall::abi_decode_validate(data)
            .unwrap()
            .shares;
        return enc::<Vault::convertToExitAssetsCall>(shares * U256::from(3) / U256::from(2));
    }
    if state.mode == Mode::Maple {
        if selector == Vault::totalAssetsCall::SELECTOR {
            return enc::<Vault::totalAssetsCall>(U256::from(4000));
        }
        if selector == Vault::unrealizedLossesCall::SELECTOR {
            return enc::<Vault::unrealizedLossesCall>(U256::from(1000));
        }
        if selector == Vault::totalSupplyCall::SELECTOR {
            return enc::<Vault::totalSupplyCall>(U256::from(2000));
        }
    }
    if selector == Vault::maxWithdrawCall::SELECTOR {
        return enc::<Vault::maxWithdrawCall>(U256::from(1));
    }
    match state.mode {
        Mode::Morpho => morpho_response(target, selector, data, state),
        Mode::Spark => spark_response(target, selector, state),
        Mode::Maple => maple_response(target, selector, state),
        Mode::Fluid => fluid_response(target, selector, state),
        Mode::Pendle => pendle_response(target, selector, state),
        Mode::Curve | Mode::Convex => curve_response(target, selector, data, state, success),
    }
}

#[tokio::test]
async fn all_six_families_value_real_quantities_and_replace_receipts_at_one_block() {
    for (mode, expected) in [
        (Mode::Morpho, 5140),
        (Mode::Spark, 4570),
        (Mode::Maple, 4550),
        (Mode::Fluid, 4890),
        (Mode::Pendle, 4324),
        (Mode::Curve, 4872),
        (Mode::Convex, 4257),
    ] {
        let fixture = Fixture::new(mode).await;
        let adapter = fixture.adapter(false);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("ethereum", adapter.read_sources(300).await),
            "{mode:?}: {:?}",
            p.errors
        );
        assert_eq!(p.total(), Decimal::from(expected), "{mode:?}");
        assert!(!p.incomplete(), "{mode:?}");
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
        let wallet = &p.sources[&format!("ethereum/{OWNER}/Wallet")];
        assert_eq!(
            wallet
                .positions
                .iter()
                .filter_map(|p| p.net_usd)
                .sum::<Decimal>(),
            Decimal::from(4040),
            "{mode:?}: receipt counted in raw wallet assets"
        );
        match mode {
            Mode::Morpho => {
                let blue = &p.sources[&format!("ethereum/{OWNER}/Morpho Blue")].positions[0];
                assert_eq!(blue.assets_usd, Some(Decimal::from(600)));
                assert_eq!(blue.debt_usd, Some(Decimal::from(100)));
                assert_eq!(blue.ltv, Some(Decimal::new(25, 2)));
                assert!(blue.components.iter().any(|c| c.kind == "collateral"
                    && c.mint == A
                    && c.amount == Decimal::from(200)));
            }
            Mode::Spark => {
                let source = &p.sources[&format!("ethereum/{OWNER}/Spark / Sky Savings")];
                let vault = source.positions.iter().find(|p| p.id == SP_USDC).unwrap();
                assert_eq!(vault.net_usd, Some(Decimal::from(400)));
                assert!(vault.details.contains("not an additional asset"));
                assert!(vault.details.contains("maxWithdraw(account): 1"));
                assert_eq!(
                    p.sources[&format!("ethereum/{OWNER}/SparkLend")].positions[0].debt_usd,
                    Some(Decimal::from(10))
                );
            }
            Mode::Maple => {
                let vault = &p.sources[&format!("ethereum/{OWNER}/Maple")].positions[0];
                assert_eq!(vault.components.len(), 3);
                assert_eq!(vault.net_usd, Some(Decimal::from(510)));
                assert!(
                    vault
                        .components
                        .iter()
                        .any(|c| c.kind == "withdrawal pending" && c.amount == Decimal::from(75))
                );
                assert!(
                    vault
                        .components
                        .iter()
                        .any(|c| c.kind == "withdrawal available" && c.amount == Decimal::from(30))
                );
            }
            Mode::Fluid => {
                let vault = &p.sources[&format!("ethereum/{OWNER}/Fluid Vaults")].positions[0];
                assert_eq!(vault.assets_usd, Some(Decimal::from(500)));
                assert_eq!(vault.debt_usd, Some(Decimal::from(100)));
                assert_eq!(vault.ltv, Some(Decimal::new(2, 1)));
                assert_eq!(
                    p.sources[&format!("ethereum/{OWNER}/Fluid DEX")].positions[0].net_usd,
                    Some(Decimal::from(50))
                );
            }
            Mode::Pendle => assert_eq!(fixture.state.simulations.load(Ordering::SeqCst), 3),
            Mode::Curve => assert_eq!(
                p.sources[&format!("ethereum/{OWNER}/Curve")]
                    .positions
                    .len(),
                5
            ),
            Mode::Convex => assert_eq!(
                p.sources[&format!("ethereum/{OWNER}/Convex")]
                    .positions
                    .len(),
                3
            ),
        }
        p.sample();
        assert_eq!(p.history.len(), 1);
    }
}

#[tokio::test]
async fn invalid_factory_ownership_pool_identity_or_reward_reads_retain_the_whole_previous_snapshot()
 {
    for mode in [
        Mode::Morpho,
        Mode::Spark,
        Mode::Maple,
        Mode::Fluid,
        Mode::Pendle,
        Mode::Curve,
        Mode::Convex,
    ] {
        let fixture = Fixture::new(mode).await;
        let adapter = fixture.adapter(false);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("ethereum", adapter.read_sources(300).await),
            "{mode:?} {:?}",
            p.errors
        );
        let total = p.total();
        fixture.state.fault.store(true, Ordering::SeqCst);
        assert!(
            !p.apply_batch("ethereum", adapter.read_sources(301).await),
            "{mode:?}: bad identity/read was accepted"
        );
        assert_eq!(p.total(), total);
        assert_eq!(p.chains["ethereum"].snapshot_cursor, Some(300));
    }
}

#[tokio::test]
async fn morpho_supply_only_idle_markets_accept_an_absent_collateral_token() {
    let fixture = Fixture::new(Mode::Morpho).await;
    fixture.state.morpho_idle.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    let blue = &portfolio.sources[&format!("ethereum/{OWNER}/Morpho Blue")].positions[0];
    assert_eq!(blue.net_usd, Some(Decimal::from(200)));
    assert_eq!(blue.components.len(), 1);
    assert_eq!(blue.components[0].mint, B);
    assert_eq!(blue.components[0].kind, "deposit");
    assert_eq!(portfolio.total(), Decimal::from(4840));
    assert!(!portfolio.incomplete());
}

#[tokio::test]
async fn missing_liability_quote_keeps_morpho_debt_unknown_while_other_vaults_remain_priced() {
    let fixture = Fixture::new(Mode::Morpho).await;
    fixture.state.missing_b.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    let blue = &p.sources[&format!("ethereum/{OWNER}/Morpho Blue")].positions[0];
    assert!(blue.net_usd.is_none());
    assert!(blue.debt_usd.is_none());
    assert!(
        blue.components
            .iter()
            .any(|c| c.kind == "debt" && c.amount == Decimal::from(100))
    );
    assert_eq!(p.total(), Decimal::from(4620));
    assert!(p.incomplete());
}

#[tokio::test]
async fn pendle_requires_a_ready_twap_but_preserves_priced_sy_interest_and_rewards() {
    let fixture = Fixture::new(Mode::Pendle).await;
    fixture.state.oracle_cold.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    assert_eq!(p.total(), Decimal::from(4084));
    assert!(p.incomplete());
    for position in &p.sources[&format!("ethereum/{OWNER}/Pendle")].positions {
        if [PT, YT, MARKET].contains(&position.id.as_str()) {
            assert!(position.net_usd.is_none());
        }
    }
    fixture.state.expired.store(true, Ordering::SeqCst);
    assert!(p.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(p.total(), Decimal::from(4344));
    assert!(!p.incomplete());
    let yt = p.sources[&format!("ethereum/{OWNER}/Pendle")]
        .positions
        .iter()
        .find(|p| p.id == YT)
        .unwrap();
    assert_eq!(yt.net_usd, Some(Decimal::ZERO));
}

#[tokio::test]
async fn only_pendle_keeps_unclaimed_rewards_on_fully_exited_positions() {
    for (mode, total) in [
        (Mode::Convex, 4040),
        (Mode::Pendle, 4064),
        (Mode::Curve, 4040),
    ] {
        let fixture = Fixture::new(mode).await;
        fixture.state.closed.store(true, Ordering::SeqCst);
        let adapter = fixture.adapter(false);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("ethereum", adapter.read_sources(300).await),
            "{:?}",
            p.errors
        );
        assert_eq!(p.total(), Decimal::from(total), "{mode:?}");
    }
}

#[tokio::test]
async fn recurring_receipt_discovery_uses_logs_instead_of_rescanning_the_catalog() {
    let fixture = Fixture::new(Mode::Curve).await;
    let adapter = fixture.adapter(false);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    let cold = fixture.state.receipt_reads.load(Ordering::SeqCst);
    assert!(p.apply_batch("ethereum", adapter.read_sources(301).await));
    let warm = fixture.state.receipt_reads.load(Ordering::SeqCst) - cold;
    assert_eq!(fixture.state.logs.load(Ordering::SeqCst), 2);
    assert!(warm < cold);
    assert_eq!(p.total(), Decimal::from(4872));
}

fn claim_discovery_reads(state: &State) -> usize {
    state.gauge_reads.load(Ordering::SeqCst)
        + state.convex_reads.load(Ordering::SeqCst)
        + state.pendle_reads.load(Ordering::SeqCst)
}

#[tokio::test]
async fn unused_curve_convex_and_pendle_positions_are_only_scanned_at_bootstrap() {
    for mode in [Mode::Curve, Mode::Convex, Mode::Pendle] {
        let fixture = Fixture::new(mode).await;
        fixture.state.empty.store(true, Ordering::SeqCst);
        let adapter = fixture.adapter(false);
        let mut portfolio = Portfolio::default();
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
        let reads = claim_discovery_reads(&fixture.state);
        if mode == Mode::Pendle {
            assert!(reads > 0, "Pendle bootstrap must discover residual claims");
        } else {
            assert_eq!(reads, 0, "{mode:?}: empty positions need no reward reads");
        }
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
        assert_eq!(
            claim_discovery_reads(&fixture.state),
            reads,
            "{mode:?}: unused claims were rescanned"
        );
        assert_eq!(portfolio.total(), Decimal::from(4040));
    }
}

#[tokio::test]
async fn wallet_events_discover_new_positions_after_an_empty_bootstrap() {
    for (mode, expected) in [
        (Mode::Curve, 4872),
        (Mode::Convex, 4257),
        (Mode::Pendle, 4324),
    ] {
        let fixture = Fixture::new(mode).await;
        fixture.state.empty.store(true, Ordering::SeqCst);
        let adapter = fixture.adapter(false);
        let mut portfolio = Portfolio::default();
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
        assert_eq!(portfolio.total(), Decimal::from(4040));
        fixture.state.empty.store(false, Ordering::SeqCst);
        fixture.state.emit_position.store(true, Ordering::SeqCst);
        assert!(
            portfolio.apply_batch("ethereum", adapter.read_sources(301).await),
            "{mode:?}: {:?}",
            portfolio.errors
        );
        assert_eq!(portfolio.total(), Decimal::from(expected), "{mode:?}");
        assert!(
            portfolio
                .sources
                .values()
                .all(|source| source.state_cursor == Some(301))
        );
    }
}

#[tokio::test]
async fn exited_curve_and_convex_stop_reward_reads_while_pendle_keeps_claims() {
    for (mode, expected) in [
        (Mode::Curve, 4040),
        (Mode::Convex, 4040),
        (Mode::Pendle, 4064),
    ] {
        let fixture = Fixture::new(mode).await;
        let adapter = fixture.adapter(false);
        let mut portfolio = Portfolio::default();
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
        fixture.state.closed.store(true, Ordering::SeqCst);
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
        assert_eq!(
            portfolio.total(),
            Decimal::from(expected),
            "{mode:?}: unexpected balance after exiting"
        );
        fixture.state.empty.store(true, Ordering::SeqCst);
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(302).await));
        assert_eq!(portfolio.total(), Decimal::from(4040));
        let reads = claim_discovery_reads(&fixture.state);
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(303).await));
        assert_eq!(
            claim_discovery_reads(&fixture.state),
            reads,
            "{mode:?}: a cleared claim remained active"
        );
    }
}

#[tokio::test]
async fn public_rpc_range_rejection_uses_and_remembers_single_block_log_queries() {
    let fixture = Fixture::new(Mode::Curve).await;
    fixture
        .state
        .single_block_logs
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    assert!(
        portfolio.apply_batch("ethereum", adapter.read_sources(303).await),
        "{:?}",
        portfolio.errors
    );
    assert_eq!(fixture.state.logs.load(Ordering::SeqCst), 7);
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(305).await));
    assert_eq!(fixture.state.logs.load(Ordering::SeqCst), 11);
    assert_eq!(portfolio.total(), Decimal::from(4872));
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(1000).await));
    assert_eq!(
        fixture.state.logs.load(Ordering::SeqCst),
        11,
        "Large catch-up should bootstrap instead of issuing hundreds of requests"
    );
}

#[test]
fn morpho_interest_fee_dilution_and_virtual_shares_match_protocol_rounding() {
    let state = MarketState {
        totalSupplyAssets: 999,
        totalSupplyShares: 9_000_000,
        totalBorrowAssets: 499,
        totalBorrowShares: 4_000_000,
        lastUpdate: 100,
        fee: 100_000_000_000_000_000,
    };
    let (supply, shares, borrowed, fees) =
        morpho::accrue(&state, U256::from(10_000_000_000_000_000_u64), 110).unwrap();
    assert_eq!(supply, U256::from(1051));
    assert_eq!(borrowed, U256::from(551));
    assert_eq!(fees, U256::from(47755));
    assert_eq!(shares, U256::from(9_047_755));
    assert_eq!(
        crypto_portfolio_tui::chains::ethereum::protocols::math::mul_div(
            U256::from(2_000_000),
            supply + U256::from(1),
            shares + U256::from(1_000_000),
            false
        )
        .unwrap(),
        U256::from(209)
    );
    assert_eq!(
        crypto_portfolio_tui::chains::ethereum::protocols::math::mul_div(
            U256::from(1_000_000),
            borrowed + U256::from(1),
            U256::from(5_000_000),
            true
        )
        .unwrap(),
        U256::from(111)
    );
    assert!(morpho::accrue(&state, U256::ZERO, 99).is_err());
}

#[test]
fn fluid_storage_share_decode_checks_exponent_overflow() {
    assert_eq!(
        fluid::decode_shares(U256::from((123_u64 << 9) | 1)).unwrap(),
        U256::from(123)
    );
    assert_eq!(
        fluid::decode_shares(U256::from(((12_u64 << 8) | 3) << 1)).unwrap(),
        U256::from(96)
    );
    assert!(fluid::decode_shares(U256::from(((255_u64 << 8) | 255) << 1)).is_err());
}

#[tokio::test]
async fn older_maple_pools_derive_impairment_aware_nav_without_a_new_exit_view() {
    let fixture = Fixture::new(Mode::Maple).await;
    fixture.state.maple_legacy.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), Decimal::from(4550));
    assert_eq!(
        p.sources[&format!("ethereum/{OWNER}/Maple")].positions[0].net_usd,
        Some(Decimal::from(510))
    );
}

#[tokio::test]
async fn incoming_transfer_logs_discover_new_receipts_and_reject_a_wrong_block_hash() {
    let fixture = Fixture::new(Mode::Curve).await;
    fixture.state.receipt_state.store(1, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    assert_eq!(p.total(), Decimal::from(4652));
    fixture.state.receipt_state.store(2, Ordering::SeqCst);
    fixture.state.bad_log.store(true, Ordering::SeqCst);
    assert!(!p.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(p.total(), Decimal::from(4652));
    fixture.state.bad_log.store(false, Ordering::SeqCst);
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(302).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), Decimal::from(4872));
    assert_eq!(p.chains["ethereum"].snapshot_cursor, Some(302));
}

#[tokio::test]
async fn a_reorg_of_the_inventory_baseline_forces_a_new_receipt_scan() {
    let fixture = Fixture::new(Mode::Curve).await;
    fixture.state.receipt_state.store(1, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    fixture.state.receipt_state.store(0, Ordering::SeqCst);
    fixture.state.reorg.store(true, Ordering::SeqCst);
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), Decimal::from(4872));
    assert_eq!(fixture.state.logs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn reverted_cold_receipt_reads_mark_coverage_unknown_and_are_retried() {
    let fixture = Fixture::new(Mode::Curve).await;
    fixture.state.unknown_receipt.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    assert_eq!(p.total(), Decimal::from(4652));
    assert!(p.incomplete());
    assert!(
        p.sources[&format!("ethereum/{OWNER}/Wallet")]
            .notices
            .iter()
            .any(|n| n.contains("coverage unknown"))
    );
    fixture.state.unknown_receipt.store(false, Ordering::SeqCst);
    assert!(p.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(p.total(), Decimal::from(4872));
    assert!(!p.incomplete());
}

#[tokio::test]
async fn indexed_pendle_identities_use_rpc_quantities_and_preserve_closed_claims() {
    for (closed, expected) in [(false, 4324), (true, 4064)] {
        let fixture = Fixture::new(Mode::Pendle).await;
        fixture.state.indexed.store(true, Ordering::SeqCst);
        fixture.state.closed.store(closed, Ordering::SeqCst);
        let adapter = fixture.adapter(false);
        let mut portfolio = Portfolio::default();
        assert!(
            portfolio.apply_batch("ethereum", adapter.read_sources(300).await),
            "{:?}",
            portfolio.errors
        );
        assert_eq!(portfolio.total(), Decimal::from(expected));
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
        assert_eq!(portfolio.total(), Decimal::from(expected));
        assert_eq!(fixture.state.index_calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn routescan_receipt_identities_use_canonical_quantities_and_keep_atomic_failure_retention() {
    let fixture = Fixture::new(Mode::Curve).await;
    Mock::given(method("GET"))
        .and(path("/history"))
        .and(wiremock::matchers::query_param("module", "account"))
        .and(wiremock::matchers::query_param(
            "action",
            "addresstokenbalance",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status":"1", "message":"OK", "result":[
                {"TokenAddress":LP,"TokenQuantity":"invalid indexed amount"},
                {"TokenAddress":META,"TokenQuantity":"99999999999999999999"}
            ]
        })))
        .with_priority(1)
        .expect(1)
        .mount(&fixture.server)
        .await;
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        portfolio.errors
    );
    assert!(!portfolio.incomplete());
    assert!(
        portfolio
            .sources
            .values()
            .all(|source| source.state_cursor == Some(300))
    );
    let total = portfolio.total();
    assert_eq!(total, Decimal::from(4872));
    let saved = serde_json::to_value(&portfolio.sources).unwrap();
    fixture.state.fault.store(true, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(portfolio.total(), total);
    assert_eq!(serde_json::to_value(&portfolio.sources).unwrap(), saved);
}

#[tokio::test]
async fn empty_pendle_index_skips_catalog_scan_but_later_events_find_positions() {
    let fixture = Fixture::new(Mode::Pendle).await;
    fixture.state.indexed.store(true, Ordering::SeqCst);
    fixture.state.index_empty.store(true, Ordering::SeqCst);
    fixture.state.empty.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    assert_eq!(portfolio.total(), Decimal::from(4040));
    assert_eq!(fixture.state.pendle_reads.load(Ordering::SeqCst), 0);
    fixture.state.empty.store(false, Ordering::SeqCst);
    fixture.state.emit_position.store(true, Ordering::SeqCst);
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(portfolio.total(), Decimal::from(4324));
    assert_eq!(fixture.state.index_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn malformed_pendle_index_uses_known_receipts_and_reports_incomplete_discovery() {
    let fixture = Fixture::new(Mode::Pendle).await;
    fixture.state.indexed.store(true, Ordering::SeqCst);
    fixture.state.index_bad.store(true, Ordering::SeqCst);
    fixture.state.closed.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    assert_eq!(portfolio.total(), Decimal::from(4064));
    assert!(fixture.state.pendle_reads.load(Ordering::SeqCst) > 0);
}

#[tokio::test]
async fn convex_only_loads_reward_token_identity_when_a_claim_is_funded() {
    let fixture = Fixture::new(Mode::Convex).await;
    fixture.state.empty.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    assert_eq!(fixture.state.reward_token_reads.load(Ordering::SeqCst), 0);
    fixture.state.empty.store(false, Ordering::SeqCst);
    fixture.state.emit_position.store(true, Ordering::SeqCst);
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(portfolio.total(), Decimal::from(4257));
    assert_eq!(fixture.state.reward_token_reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failed_known_gauge_balance_retains_the_previous_snapshot() {
    let fixture = Fixture::new(Mode::Curve).await;
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    fixture.state.unknown_gauge.store(true, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(portfolio.total(), Decimal::from(4872));
    assert_eq!(portfolio.chains["ethereum"].snapshot_cursor, Some(300));
    fixture.state.unknown_gauge.store(false, Ordering::SeqCst);
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(302).await));
    assert_eq!(portfolio.total(), Decimal::from(4872));
}

#[tokio::test]
async fn an_unknown_cold_gauge_balance_reports_coverage_and_is_retried() {
    let fixture = Fixture::new(Mode::Curve).await;
    fixture.state.unknown_gauge.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    assert!(portfolio.incomplete());
    assert!(
        portfolio
            .sources
            .values()
            .flat_map(|s| &s.notices)
            .any(|n| n.contains("gauge balance coverage unknown"))
    );
    fixture.state.unknown_gauge.store(false, Ordering::SeqCst);
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(portfolio.total(), Decimal::from(4872));
    assert!(!portfolio.incomplete());
}

#[tokio::test]
async fn large_curve_and_convex_catalogs_do_not_trigger_unrelated_balance_or_metadata_reads() {
    for (mode, total) in [(Mode::Curve, 4872), (Mode::Convex, 4257)] {
        let fixture = Fixture::new(mode).await;
        fixture.state.large_catalog.store(true, Ordering::SeqCst);
        let adapter = fixture.adapter(false);
        let mut portfolio = Portfolio::default();
        assert!(
            portfolio.apply_batch("ethereum", adapter.read_sources(300).await),
            "{mode:?}: {:?}",
            portfolio.errors
        );
        assert_eq!(portfolio.total(), Decimal::from(total));
        assert_eq!(
            fixture.state.unused_reads.load(Ordering::SeqCst),
            0,
            "{mode:?}: scanned unrelated catalog entries"
        );
    }
}

#[tokio::test]
async fn indexed_api_outages_report_partial_coverage_and_retry_without_a_global_scan() {
    for mode in [Mode::Curve, Mode::Convex, Mode::Pendle] {
        let fixture = Fixture::new(mode).await;
        fixture.state.large_catalog.store(true, Ordering::SeqCst);
        fixture.state.empty.store(true, Ordering::SeqCst);
        fixture.state.index_outage.store(true, Ordering::SeqCst);
        let adapter = fixture.adapter(false);
        let mut portfolio = Portfolio::default();
        assert!(
            portfolio.apply_batch("ethereum", adapter.read_sources(300).await),
            "{mode:?}: {:?}",
            portfolio.errors
        );
        assert!(
            portfolio.incomplete(),
            "{mode:?}: missing index was treated as complete"
        );
        assert_eq!(fixture.state.unused_reads.load(Ordering::SeqCst), 0);
        fixture.state.index_outage.store(false, Ordering::SeqCst);
        assert!(
            portfolio.apply_batch("ethereum", adapter.read_sources(301).await),
            "{mode:?}: {:?}",
            portfolio.errors
        );
        assert!(
            !portfolio.incomplete(),
            "{mode:?}: {:?}",
            portfolio
                .sources
                .values()
                .flat_map(|s| &s.notices)
                .collect::<Vec<_>>()
        );
        assert_eq!(portfolio.total(), Decimal::from(4040));
        assert_eq!(fixture.state.unused_reads.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn empty_staking_balances_are_complete_and_do_not_repeat_convex_bootstrap() {
    for mode in [Mode::Curve, Mode::Convex] {
        let fixture = Fixture::new(mode).await;
        fixture.state.empty.store(true, Ordering::SeqCst);
        fixture.state.large_catalog.store(true, Ordering::SeqCst);
        let adapter = fixture.adapter(false);
        let mut portfolio = Portfolio::default();
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
        assert!(
            !portfolio.incomplete(),
            "{:?}",
            portfolio
                .sources
                .values()
                .flat_map(|s| &s.notices)
                .collect::<Vec<_>>()
        );
        assert_eq!(portfolio.total(), Decimal::from(4040));
        assert_eq!(fixture.state.unused_reads.load(Ordering::SeqCst), 0);
        let reads = fixture.state.convex_stake_reads.load(Ordering::SeqCst);
        assert_eq!(reads, usize::from(mode == Mode::Convex));
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
        assert!(!portfolio.incomplete());
        assert_eq!(
            fixture.state.convex_stake_reads.load(Ordering::SeqCst),
            reads
        );
    }
}

#[tokio::test]
async fn canonical_convex_stake_is_found_without_a_catalog_or_token_receipt_hint() {
    let fixture = Fixture::new(Mode::Convex).await;
    fixture
        .state
        .empty_convex_catalog
        .store(true, Ordering::SeqCst);
    fixture
        .state
        .omit_vault_receipts
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        portfolio.errors
    );
    assert_eq!(portfolio.total(), Decimal::from(4257));
    assert!(!portfolio.incomplete());
    assert_eq!(fixture.state.convex_stake_reads.load(Ordering::SeqCst), 1);
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(portfolio.total(), Decimal::from(4257));
    assert_eq!(fixture.state.unused_reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unstaked_convex_deposit_receipts_stay_visible() {
    let fixture = Fixture::new(Mode::Convex).await;
    fixture
        .state
        .convex_deposit_only
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    let positions = &portfolio.sources[&format!("ethereum/{OWNER}/Convex")].positions;
    let lp = positions
        .iter()
        .find(|position| position.id == "0/LP")
        .unwrap();
    assert!(
        lp.components
            .iter()
            .any(|component| component.kind == "deposit")
    );
    assert!(
        !lp.components
            .iter()
            .any(|component| component.kind == "staked LP")
    );
}

#[tokio::test]
async fn curve_wallet_hint_finds_an_open_gauge_without_an_indexed_receipt() {
    let fixture = Fixture::new(Mode::Curve).await;
    fixture
        .state
        .omit_vault_receipts
        .store(true, Ordering::SeqCst);
    Mock::given(method("GET"))
        .and(path(format!("/curve-users/{OWNER}/positions")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "chain": "ethereum",
            "positions": [{"pool_address": CPOOL}]
        })))
        .with_priority(1)
        .expect(1)
        .mount(&fixture.server)
        .await;
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    let positions = &portfolio.sources[&format!("ethereum/{OWNER}/Curve")].positions;
    assert!(
        positions
            .iter()
            .any(|position| position.id == format!("{GAUGE}/gauge LP"))
    );
    assert!(
        positions
            .iter()
            .any(|position| position.id == format!("{GAUGE}/CRV"))
    );
}

#[tokio::test]
async fn curve_wallet_hint_outage_keeps_known_principal_and_retries_discovery() {
    let fixture = Fixture::new(Mode::Curve).await;
    fixture.state.curve_hint_down.store(true, Ordering::SeqCst);
    fixture.state.large_catalog.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    assert_eq!(portfolio.total(), Decimal::from(4872));
    assert!(portfolio.incomplete());
    fixture.state.curve_hint_down.store(false, Ordering::SeqCst);
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(portfolio.total(), Decimal::from(4872));
    assert!(!portfolio.incomplete());
    assert_eq!(fixture.state.unused_reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unrelated_staking_contracts_are_not_accepted_as_convex_lp_custody() {
    let fixture = Fixture::new(Mode::Convex).await;
    fixture.state.empty.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    fixture.state.emit_position.store(true, Ordering::SeqCst);
    fixture.state.unrelated_stake.store(true, Ordering::SeqCst);
    assert!(
        portfolio.apply_batch("ethereum", adapter.read_sources(301).await),
        "{:?}",
        portfolio.errors
    );
    assert_eq!(portfolio.total(), Decimal::from(4040));
    assert!(!portfolio.incomplete());
    assert_eq!(fixture.state.convex_stake_reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn zero_wallet_vault_shares_do_not_hide_maple_withdrawals_or_scan_unowned_ftokens() {
    for mode in [Mode::Maple, Mode::Fluid] {
        let fixture = Fixture::new(mode).await;
        fixture
            .state
            .omit_vault_receipts
            .store(true, Ordering::SeqCst);
        let adapter = fixture.adapter(false);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("ethereum", adapter.read_sources(300).await),
            "{mode:?}: {:?}",
            p.errors
        );
        assert_eq!(
            fixture.state.vault_share_reads.load(Ordering::SeqCst),
            0,
            "{mode:?}: scanned unowned vault shares"
        );
        if mode == Mode::Maple {
            let positions = &p.sources[&format!("ethereum/{OWNER}/Maple")].positions;
            assert!(
                positions
                    .iter()
                    .flat_map(|p| &p.components)
                    .any(|c| c.kind == "withdrawal pending" && c.amount > Decimal::ZERO)
            );
            assert!(
                positions
                    .iter()
                    .flat_map(|p| &p.components)
                    .all(|c| c.kind != "deposit")
            );
        } else {
            assert!(
                !p.sources
                    .contains_key(&format!("ethereum/{OWNER}/Fluid Lending"))
            );
            assert!(
                p.sources
                    .contains_key(&format!("ethereum/{OWNER}/Fluid Vaults"))
            );
        }
    }
}
