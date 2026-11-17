use alloy_primitives::{
    Address, B256, U256,
    aliases::{I24, U24, U160},
    hex, keccak256,
};
use alloy_sol_types::{SolCall, SolValue};
use crypto_portfolio_tui::{
    chains::ethereum::{
        Ethereum,
        abi::{CallResult, ERC20, MULTICALL, Multicall3, NATIVE_ETH},
        protocols::uniswap_v4::{
            POOL_MANAGER, POSITION_MANAGER, PoolKey, PositionManagerV4, STATE_VIEW, StateView,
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

const WALLET: &str = "0x00000000000000000000000000000000000000aa";
const A: &str = "0x1111111111111111111111111111111111111111";
const B: &str = "0x2222222222222222222222222222222222222222";

fn addr(s: &str) -> Address {
    Address::from_str(s).unwrap()
}
fn encoded<T: SolCall>(value: T::Return) -> Vec<u8> {
    T::abi_encode_returns(&value)
}

#[derive(Default)]
struct State {
    fault: AtomicUsize,
    closed: AtomicBool,
    native: AtomicBool,
    hooked: AtomicBool,
    missing_b: AtomicBool,
    reorg: AtomicBool,
    swapped: AtomicBool,
    index_pages: AtomicUsize,
    routescan_fault: AtomicUsize,
    configured_hints: AtomicBool,
    pool_reads: AtomicUsize,
    range_reads: AtomicUsize,
    metadata_reads: AtomicUsize,
}

impl State {
    fn key(&self) -> PoolKey {
        PoolKey {
            currency0: if self.native.load(Ordering::SeqCst) {
                Address::ZERO
            } else {
                addr(A)
            },
            currency1: addr(B),
            fee: U24::from(3000),
            tickSpacing: I24::try_from(60).unwrap(),
            hooks: if self.hooked.load(Ordering::SeqCst) {
                Address::repeat_byte(7)
            } else {
                Address::ZERO
            },
        }
    }
    fn pool_id(&self) -> B256 {
        keccak256(self.key().abi_encode())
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
        Mock::given(method("GET"))
            .and(path("/tokens"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tokens":[
                {"chainId":1,"address":A,"symbol":"AAA","decimals":0},
                {"chainId":1,"address":B,"symbol":"BBB","decimals":0},
                {"chainId":1,"address":POSITION_MANAGER,"symbol":"UNI-V4-POSM","decimals":0}
            ]})))
            .expect(1)
            .mount(&server)
            .await;

        let observed = state.clone();
        Mock::given(method("GET"))
            .and(path(format!("/index/tokens/{POSITION_MANAGER}/instances")))
            .respond_with(move |r: &Request| {
                observed.index_pages.fetch_add(1, Ordering::SeqCst);
                let query: std::collections::BTreeMap<_, _> =
                    r.url.query_pairs().into_owned().collect();
                assert_eq!(
                    query.get("holder_address_hash").map(String::as_str),
                    Some(WALLET)
                );
                let page_two = query.contains_key("unique_token");
                if page_two {
                    assert_eq!(query["unique_token"], "9");
                }
                let fault = observed.fault.load(Ordering::SeqCst);
                let id = if page_two && fault != 3 { "10" } else { "9" };
                let next = if fault == 2 || (page_two && fault != 7) {
                    Value::Null
                } else {
                    json!({"unique_token":"9"})
                };
                // Deliberately false metadata: only the token ID is a discovery hint.
                ResponseTemplate::new(200).set_body_json(json!({
                    "items":[{"id":id,"liquidity":"999999999","usd_value":"999999999"}],
                    "next_page_params":next
                }))
            })
            .mount(&server)
            .await;

        let observed = state.clone();
        Mock::given(method("GET"))
            .and(path_regex("^/prices/current/"))
            .respond_with(move |_: &Request| {
                let mut coins = serde_json::Map::new();
                let now = Timestamp::now().as_second();
                coins.insert(
                    "coingecko:ethereum".into(),
                    json!({"price":2000,"timestamp":now,"confidence":0.99}),
                );
                coins.insert(
                    format!("ethereum:{A}"),
                    json!({"price":2,"decimals":0,"timestamp":now,"confidence":0.99}),
                );
                if !observed.missing_b.load(Ordering::SeqCst) {
                    coins.insert(
                        format!("ethereum:{B}"),
                        json!({"price":1,"decimals":0,"timestamp":now,"confidence":0.99}),
                    );
                }
                ResponseTemplate::new(200).set_body_json(json!({"coins":coins}))
            })
            .mount(&server)
            .await;

        let observed = state.clone();
        Mock::given(method("POST"))
            .respond_with(move |r: &Request| rpc_response(r, &observed))
            .mount(&server)
            .await;
        Self { server, state }
    }
    fn adapter(&self) -> Ethereum {
        self.adapter_indexer("/index")
    }
    fn adapter_indexer(&self, indexer: &str) -> Ethereum {
        self.adapter_hints(Some(indexer), Vec::new())
    }
    fn adapter_hints(&self, indexer: Option<&str>, hints: Vec<String>) -> Ethereum {
        let configured_indexer = indexer;
        let indexer = indexer.unwrap_or("/unused");
        let url = self.server.uri();
        let config: Config = toml::from_str(&format!(
            r#"[[wallets]]
label="V4"
address="{WALLET}"
chains = ["ethereum"]


[chains.ethereum]
rpc_url="{url}"
multicall_batch_size=3
[chains.ethereum.tokens]
registry_url="{url}/tokens"
[chains.ethereum.prices]
api_url="{url}"
[chains.ethereum.protocols]
aave=false
compound_v3=false
uniswap_v3=false
uniswap_v4=true
morpho=false
spark=false
maple=false
fluid=false
pendle=false
curve=false
convex=false
uniswap_v4_indexer_url="{url}{indexer}"
"#
        ))
        .unwrap();
        let ChainSettings::Ethereum(chain) = &config.chains["ethereum"] else {
            unreachable!()
        };
        let mut chain = chain.clone();
        if configured_indexer.is_none() {
            chain.protocols.uniswap_v4_indexer_url = None;
        }
        if !hints.is_empty() {
            chain
                .protocols
                .uniswap_v4_nft_ids
                .insert(format!("0x{}", WALLET[2..].to_ascii_uppercase()), hints);
        }
        Ethereum::new(chain, config.tokens.clone()).unwrap()
    }
}

async fn routescan_fixture() -> Fixture {
    let fixture = Fixture::new().await;
    let observed = fixture.state.clone();
    Mock::given(method("GET"))
        .and(path(format!("/v2/network/mainnet/evm/1/address/{WALLET}/erc721-holdings")))
        .respond_with(move |request: &Request| {
            observed.index_pages.fetch_add(1, Ordering::SeqCst);
            let query: std::collections::BTreeMap<_, _> = request.url.query_pairs().into_owned().collect();
            assert_eq!(query["limit"], "100");
            let second = query.contains_key("next");
            if second { assert_eq!(query["next"], "opaque-second"); }
            let fault = observed.routescan_fault.load(Ordering::SeqCst);
            let row = |id: &str| json!({"chainId":"1","tokenAddress":POSITION_MANAGER,"tokenId":id,"tokenQuantity":"999999999","usdValue":"999999999"});
            let unrelated = json!({"chainId":"1","tokenAddress":A,"tokenId":"77"});
            let mut items = if second { vec![row("10")] } else { vec![unrelated.clone(),row("9")] };
            // The URL must never be followed, even for a legitimate next page.
            let mut links = json!({"next":"https://untrusted.invalid/never-follow","nextToken":if second {"unused-third"}else{"opaque-second"}});
            if second {
                match fault {
                    1 => items[0]["chainId"] = json!("8453"),
                    2 => items = vec![row("9")],
                    3 => { items.clear(); links = json!({}); }
                    4 => { items = vec![unrelated.clone()]; links["nextToken"] = json!("opaque-second"); }
                    5 => items = vec![row("10");101],
                    6 => items[0]["tokenId"] = json!("not-an-id"),
                    7 => { items = vec![unrelated]; links = json!({"next":"https://untrusted.invalid/never-follow"}); }
                    8 => items.clear(),
                    _ => {}
                }
            }
            ResponseTemplate::new(200).set_body_json(json!({"items":items,"link":links}))
        })
        .mount(&fixture.server).await;
    fixture
}

#[tokio::test]
async fn native_routescan_filters_collections_paginates_and_uses_only_canonical_quantities() {
    let fixture = routescan_fixture().await;
    let adapter = fixture.adapter_indexer("/v2/network/mainnet/evm/1");
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), Decimal::from(15_031_205));
    assert_eq!(
        p.sources[&format!("ethereum/{WALLET}/Uniswap v4")]
            .positions
            .len(),
        2
    );
    assert_eq!(fixture.state.index_pages.load(Ordering::SeqCst), 2);
    assert!(
        p.sources
            .values()
            .all(|source| source.state_cursor == Some(300))
    );
    // Valid API IDs cannot override same-block NFT ownership.
    fixture.state.fault.store(1, Ordering::SeqCst);
    assert!(!p.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(p.total(), Decimal::from(15_031_205));
    assert!(
        p.sources
            .values()
            .all(|source| source.state_cursor == Some(300))
    );
}

#[tokio::test]
async fn malformed_or_incomplete_routescan_pages_retain_the_previous_snapshot() {
    for fault in 1..=8 {
        let fixture = routescan_fixture().await;
        let adapter = fixture.adapter_indexer("/v2/network/mainnet/evm/1");
        let mut p = Portfolio::default();
        assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
        let total = p.total();
        fixture.state.routescan_fault.store(fault, Ordering::SeqCst);
        fixture.state.reorg.store(true, Ordering::SeqCst);
        assert!(
            !p.apply_batch("ethereum", adapter.read_sources(301).await),
            "Fault {fault} should reject discovery"
        );
        assert_eq!(p.total(), total);
        assert!(
            p.sources
                .values()
                .all(|source| source.state_cursor == Some(300))
        );
    }
}

fn rpc_response(request: &Request, state: &State) -> ResponseTemplate {
    let body: Value = request.body_json().unwrap();
    let params = &body["params"];
    let result = match body["method"].as_str().unwrap() {
        "eth_chainId" => json!("0x1"),
        "eth_getBlockByNumber" => {
            let n = u64::from_str_radix(params[0].as_str().unwrap().trim_start_matches("0x"), 16)
                .unwrap();
            let hash = if n == 300 && state.reorg.load(Ordering::SeqCst) {
                999
            } else {
                n
            };
            json!({"number":format!("0x{n:x}"),"hash":format!("0x{hash:064x}"),"timestamp":format!("0x{:x}",Timestamp::now().as_second())})
        }
        "eth_call" => {
            assert_eq!(params[0]["to"], MULTICALL);
            assert_eq!(params[1]["requireCanonical"], true);
            let block = u64::from_str_radix(
                params[1]["blockHash"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("0x"),
                16,
            )
            .unwrap();
            let bytes = hex::decode(params[0]["data"].as_str().unwrap()).unwrap();
            let batch = Multicall3::aggregate3Call::abi_decode_validate(&bytes).unwrap();
            assert!(batch.calls.len() <= 5);
            let mut results = Vec::new();
            for call in batch.calls {
                let target = format!("{:#x}", call.target);
                let selector = &call.callData[..4];
                let mut success = true;
                let data = match target.as_str() {
                    MULTICALL if selector == Multicall3::getChainIdCall::SELECTOR => {
                        encoded::<Multicall3::getChainIdCall>(U256::from(1))
                    }
                    MULTICALL if selector == Multicall3::getBlockNumberCall::SELECTOR => {
                        encoded::<Multicall3::getBlockNumberCall>(U256::from(block))
                    }
                    MULTICALL => encoded::<Multicall3::getEthBalanceCall>(U256::from(
                        2_000_000_000_000_000_000_u64,
                    )),
                    POSITION_MANAGER => {
                        if state.configured_hints.load(Ordering::SeqCst)
                            && selector == PositionManagerV4::ownerOfCall::SELECTOR
                            && PositionManagerV4::ownerOfCall::abi_decode_validate(&call.callData)
                                .unwrap()
                                .tokenId
                                == U256::from(12)
                        {
                            assert!(
                                call.allowFailure,
                                "Burned hint probes must not revert the aggregate"
                            );
                            success = false;
                            Vec::new()
                        } else {
                            manager_result(selector, &call.callData, state)
                        }
                    }
                    STATE_VIEW => view_result(selector, &call.callData, state, &mut success),
                    _ if selector == ERC20::balanceOfCall::SELECTOR => {
                        assert_ne!(
                            call.target,
                            Address::ZERO,
                            "Native ETH was treated as ERC-20"
                        );
                        encoded::<ERC20::balanceOfCall>(U256::from(match target.as_str() {
                            A => 100,
                            B => 50,
                            _ => 0,
                        }))
                    }
                    _ if selector == ERC20::decimalsCall::SELECTOR => {
                        assert!(matches!(target.as_str(), A | B));
                        state.metadata_reads.fetch_add(1, Ordering::SeqCst);
                        encoded::<ERC20::decimalsCall>(0)
                    }
                    _ if selector == ERC20::symbolCall::SELECTOR => {
                        encoded::<ERC20::symbolCall>(if target == A { "AAA" } else { "BBB" }.into())
                    }
                    _ => panic!("Unexpected v4 test call to {target}"),
                };
                results.push(CallResult {
                    success,
                    returnData: data.into(),
                });
            }
            json!(hex::encode_prefixed(
                Multicall3::aggregate3Call::abi_encode_returns(&results)
            ))
        }
        "eth_getLogs" => {
            if state.swapped.load(Ordering::SeqCst) {
                let incoming = params[0]["topics"][1].is_null();
                let n = u64::from_str_radix(
                    params[0]["fromBlock"]
                        .as_str()
                        .unwrap()
                        .trim_start_matches("0x"),
                    16,
                )
                .unwrap();
                let (from, to, id, index) = if incoming {
                    (addr(B), addr(WALLET), 11, 1)
                } else {
                    (addr(WALLET), addr(B), 9, 0)
                };
                json!([{
                    "address":POSITION_MANAGER,"blockNumber":format!("0x{n:x}"),"blockHash":format!("0x{n:064x}"),"logIndex":format!("0x{index:x}"),"removed":false,
                    "topics":[format!("{:#x}",keccak256("Transfer(address,address,uint256)")),format!("{:#x}",from.into_word()),format!("{:#x}",to.into_word()),format!("0x{id:064x}")]
                }])
            } else {
                json!([])
            }
        }
        _ => panic!("Unexpected RPC method"),
    };
    ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result}))
}

fn manager_result(selector: &[u8], data: &[u8], state: &State) -> Vec<u8> {
    let fault = state.fault.load(Ordering::SeqCst);
    if selector == PositionManagerV4::poolManagerCall::SELECTOR {
        encoded::<PositionManagerV4::poolManagerCall>(if fault == 5 {
            Address::ZERO
        } else {
            addr(POOL_MANAGER)
        })
    } else if selector == PositionManagerV4::balanceOfCall::SELECTOR {
        let count = if state.closed.load(Ordering::SeqCst) {
            0
        } else if fault == 8 {
            1001
        } else {
            2
        };
        encoded::<PositionManagerV4::balanceOfCall>(U256::from(count))
    } else if selector == PositionManagerV4::ownerOfCall::SELECTOR {
        let id = PositionManagerV4::ownerOfCall::abi_decode_validate(data)
            .unwrap()
            .tokenId;
        encoded::<PositionManagerV4::ownerOfCall>(
            if fault == 1
                || (state.configured_hints.load(Ordering::SeqCst)
                    && id == U256::from(11)
                    && !state.swapped.load(Ordering::SeqCst))
            {
                addr(B)
            } else {
                addr(WALLET)
            },
        )
    } else {
        let id = PositionManagerV4::getPoolAndPositionInfoCall::abi_decode_validate(data)
            .unwrap()
            .tokenId;
        assert!(
            id == U256::from(9)
                || id == U256::from(10)
                || (state.swapped.load(Ordering::SeqCst) && id == U256::from(11))
        );
        let mut packed = state.pool_id().0;
        // Top 25 bytes are the pool hash, then upper/lower signed int24 and subscriber flag.
        packed[25..].copy_from_slice(&[0, 0, 60, 255, 255, 196, 0]);
        if fault == 4 {
            packed[0] ^= 1;
        }
        encoded::<PositionManagerV4::getPoolAndPositionInfoCall>(
            PositionManagerV4::getPoolAndPositionInfoReturn {
                poolKey: state.key(),
                info: U256::from_be_bytes(packed),
            },
        )
    }
}

fn view_result(selector: &[u8], data: &[u8], state: &State, success: &mut bool) -> Vec<u8> {
    if selector == StateView::poolManagerCall::SELECTOR {
        encoded::<StateView::poolManagerCall>(addr(POOL_MANAGER))
    } else if selector == StateView::getSlot0Call::SELECTOR {
        state.pool_reads.fetch_add(1, Ordering::SeqCst);
        let query = StateView::getSlot0Call::abi_decode_validate(data).unwrap();
        assert_eq!(query.poolId, state.pool_id());
        encoded::<StateView::getSlot0Call>(StateView::getSlot0Return {
            sqrtPriceX96: U160::from(1) << 96,
            tick: I24::ZERO,
            protocolFee: U24::ZERO,
            lpFee: U24::from(3000),
        })
    } else if selector == StateView::getFeeGrowthInsideCall::SELECTOR {
        state.range_reads.fetch_add(1, Ordering::SeqCst);
        let query = StateView::getFeeGrowthInsideCall::abi_decode_validate(data).unwrap();
        assert_eq!(query.poolId, state.pool_id());
        assert_eq!(
            (query.tickLower.as_i32(), query.tickUpper.as_i32()),
            (-60, 60)
        );
        *success = state.fault.load(Ordering::SeqCst) != 6;
        encoded::<StateView::getFeeGrowthInsideCall>(StateView::getFeeGrowthInsideReturn {
            feeGrowthInside0X128: U256::from(3) << 128,
            feeGrowthInside1X128: U256::from(1) << 128,
        })
    } else {
        let query = StateView::getPositionInfoCall::abi_decode_validate(data).unwrap();
        assert_eq!(query.poolId, state.pool_id());
        let key_for = |id: u8| {
            keccak256(
                hex::decode(format!(
                    "{}ffffc400003c{id:064x}",
                    POSITION_MANAGER.trim_start_matches("0x")
                ))
                .unwrap(),
            )
        };
        let liquidity = if query.positionId == key_for(9) {
            1_000_000
        } else if state.swapped.load(Ordering::SeqCst) && query.positionId == key_for(11) {
            3_000_000
        } else {
            assert_eq!(
                query.positionId,
                key_for(10),
                "V4 salt must use each NFT's ID"
            );
            2_000_000
        };
        encoded::<StateView::getPositionInfoCall>(StateView::getPositionInfoReturn {
            liquidity,
            feeGrowthInside0LastX128: U256::from(1) << 128,
            feeGrowthInside1LastX128: U256::ZERO,
        })
    }
}

#[tokio::test]
async fn v4_discovers_paginated_nfts_and_values_principal_and_fees_at_one_block() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let source = &p.sources[&format!("ethereum/{WALLET}/Uniswap v4")];
    assert_eq!(source.positions.len(), 2);
    assert_eq!(
        source
            .positions
            .iter()
            .filter_map(|p| p.net_usd)
            .sum::<Decimal>(),
        Decimal::from(15_026_955)
    );
    assert_eq!(p.total(), Decimal::from(15_031_205));
    assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    assert_eq!(fixture.state.index_pages.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.state.pool_reads.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.state.range_reads.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.state.metadata_reads.load(Ordering::SeqCst), 2);
    assert!(
        !p.sources[&format!("ethereum/{WALLET}/Wallet")]
            .positions
            .iter()
            .any(|p| p.mint.as_deref() == Some(POSITION_MANAGER))
    );
}

#[tokio::test]
async fn native_eth_pool_legs_use_18_decimals_and_the_eth_quote() {
    let fixture = Fixture::new().await;
    fixture.state.native.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    let positions = &p.sources[&format!("ethereum/{WALLET}/Uniswap v4")].positions;
    assert_eq!(
        positions.iter().filter_map(|p| p.net_usd).sum::<Decimal>(),
        Decimal::from(3_008_985) + Decimal::from_str("0.00000001201797").unwrap()
    );
    for position in positions {
        let principal = position
            .components
            .iter()
            .find(|c| c.kind == "principal" && c.mint == NATIVE_ETH)
            .unwrap();
        assert_eq!(principal.symbol, "ETH");
        assert!(principal.amount < Decimal::new(1, 12));
        assert_eq!(principal.price_usd, Some(Decimal::from(2000)));
    }
}

#[tokio::test]
async fn custom_hooks_and_missing_quotes_leave_whole_v4_positions_unpriced() {
    for hooked in [false, true] {
        let fixture = Fixture::new().await;
        fixture.state.hooked.store(hooked, Ordering::SeqCst);
        fixture.state.missing_b.store(!hooked, Ordering::SeqCst);
        let adapter = fixture.adapter();
        let mut p = Portfolio::default();
        assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
        for position in &p.sources[&format!("ethereum/{WALLET}/Uniswap v4")].positions {
            assert_eq!(position.net_usd, None);
            assert!(position.valuation_error.is_some());
            if hooked {
                assert!(
                    position
                        .valuation_error
                        .as_ref()
                        .unwrap()
                        .contains("Custom hook")
                );
            }
        }
        assert_eq!(p.total(), Decimal::from(if hooked { 4250 } else { 4200 }));
        assert!(p.incomplete());
    }
}

#[tokio::test]
async fn lag_duplicates_ownership_bad_pool_keys_failed_reads_and_limits_retain_the_previous_snapshot()
 {
    for fault in 1..=8 {
        let fixture = Fixture::new().await;
        let adapter = fixture.adapter();
        let mut p = Portfolio::default();
        assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
        let total = p.total();
        fixture.state.fault.store(fault, Ordering::SeqCst);
        // Indexer faults matter when discovery is required. A reorg discards
        // the old inventory; ordinary refreshes deliberately skip the indexer.
        if matches!(fault, 2 | 3 | 7) {
            fixture.state.reorg.store(true, Ordering::SeqCst);
        }
        assert!(
            !p.apply_batch("ethereum", adapter.read_sources(301).await),
            "Fault {fault} should reject the snapshot"
        );
        assert_eq!(p.total(), total);
        assert_eq!(p.chains["ethereum"].snapshot_cursor, Some(300));
    }
}

#[tokio::test]
async fn recurring_v4_refresh_reuses_ids_but_reads_fresh_pool_state() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    fixture.state.fault.store(2, Ordering::SeqCst); // The indexer now returns an incomplete inventory.
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(fixture.state.index_pages.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.state.pool_reads.load(Ordering::SeqCst), 2);
    assert!(
        portfolio
            .sources
            .values()
            .all(|s| s.state_cursor == Some(301))
    );
}

#[tokio::test]
async fn v4_transfer_events_replace_an_nft_even_when_the_count_is_unchanged() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
    fixture.state.swapped.store(true, Ordering::SeqCst);
    fixture.state.fault.store(6, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(portfolio.chains["ethereum"].snapshot_cursor, Some(300));
    fixture.state.fault.store(0, Ordering::SeqCst);
    assert!(portfolio.apply_batch("ethereum", adapter.read_sources(302).await));
    let ids: std::collections::BTreeSet<_> = portfolio.sources
        [&format!("ethereum/{WALLET}/Uniswap v4")]
        .positions
        .iter()
        .map(|p| p.id.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(ids, ["10", "11"].into_iter().collect());
    assert_eq!(fixture.state.index_pages.load(Ordering::SeqCst), 2);
    let requests = fixture.server.received_requests().await.unwrap();
    let logs: Vec<Value> = requests
        .iter()
        .filter_map(|r| r.body_json::<Value>().ok())
        .filter(|v| v["method"] == "eth_getLogs")
        .collect();
    assert!(logs.iter().all(|v| v["params"][0]["fromBlock"] == "0x12d"));
}

#[tokio::test]
async fn zero_nft_count_skips_indexer_and_removes_closed_positions() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    fixture.state.closed.store(true, Ordering::SeqCst);
    assert!(p.apply_batch("ethereum", adapter.read_sources(301).await));
    assert!(
        !p.sources
            .contains_key(&format!("ethereum/{WALLET}/Uniswap v4"))
    );
    assert_eq!(fixture.state.index_pages.load(Ordering::SeqCst), 2);
    assert_eq!(p.total(), Decimal::from(4250));
}

#[tokio::test]
async fn configured_hints_prove_current_custody_skip_stale_ids_and_reconcile_new_nfts() {
    let fixture = Fixture::new().await;
    fixture.state.configured_hints.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter_hints(
        None,
        vec!["9".into(), "0xa".into(), "11".into(), "12".into()],
    );
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let key = format!("ethereum/{WALLET}/Uniswap v4");
    assert_eq!(p.sources[&key].positions.len(), 2);
    assert!(
        p.sources[&key]
            .positions
            .iter()
            .all(|p| p.net_usd.is_some())
    );
    assert_eq!(fixture.state.index_pages.load(Ordering::SeqCst), 0);
    fixture.state.swapped.store(true, Ordering::SeqCst);
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert!(
        p.sources[&key]
            .positions
            .iter()
            .any(|p| p.id.ends_with("/11"))
    );
    assert!(
        !p.sources[&key]
            .positions
            .iter()
            .any(|p| p.id.ends_with("/9"))
    );
    let previous = serde_json::to_value(&p.sources).unwrap();
    fixture.state.fault.store(1, Ordering::SeqCst);
    assert!(!p.apply_batch("ethereum", adapter.read_sources(302).await));
    assert_eq!(serde_json::to_value(&p.sources).unwrap(), previous);
    assert_eq!(fixture.state.index_pages.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn incomplete_configured_hints_cannot_publish_a_fraction_of_an_nft_inventory() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter_hints(None, vec!["9".into()]);
    let mut p = Portfolio::default();
    assert!(!p.apply_batch("ethereum", adapter.read_sources(300).await));
    assert!(p.sources.is_empty());
    assert_eq!(fixture.state.index_pages.load(Ordering::SeqCst), 0);
}
