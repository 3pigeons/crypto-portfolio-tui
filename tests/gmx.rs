//! End-to-end GMX pool fixtures exercise the production EVM snapshot pipeline.
use alloy_primitives::{Address, B256, I256, U256, hex};
use alloy_sol_types::SolCall;
use crypto_portfolio_tui::{
    chains::{
        arbitrum::Arbitrum,
        avalanche::Avalanche,
        evm::{
            abi::{ARBSYS, ArbSys, CallResult, ERC20, MULTICALL, Multicall3},
            network::Network,
            protocols::gmx::{
                self,
                abi::{DataStore, Glv, GlvInfo, GlvReader, Market, PoolValueInfo, Reader},
            },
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
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path, path_regex},
};

const WALLET: &str = "0x00000000000000000000000000000000000000aa";
const GM: &str = "0x1111111111111111111111111111111111111111";
const GM2: &str = "0x5555555555555555555555555555555555555555";
const GLV: &str = "0x2222222222222222222222222222222222222222";
const LONG: &str = "0x3333333333333333333333333333333333333333";
const SHORT: &str = "0x4444444444444444444444444444444444444444";
fn addr(s: &str) -> Address {
    Address::from_str(s).unwrap()
}
fn encoded<T: SolCall>(v: T::Return) -> Vec<u8> {
    T::abi_encode_returns(&v)
}
fn market() -> Market {
    Market {
        marketToken: addr(GM),
        indexToken: addr(LONG),
        longToken: addr(LONG),
        shortToken: addr(SHORT),
    }
}
fn glv() -> Glv {
    Glv {
        glvToken: addr(GLV),
        longToken: addr(LONG),
        shortToken: addr(SHORT),
    }
}
fn units(n: u64, decimals: u32) -> U256 {
    U256::from(n) * U256::from(10).pow(U256::from(decimals))
}

#[derive(Default)]
struct State {
    oracle_mode: AtomicU8,
    empty: AtomicBool,
    wrong_identity: AtomicBool,
    wrong_block: AtomicBool,
    negative_nav: AtomicBool,
    nav_revert: AtomicBool,
    bad_decimals: AtomicBool,
    llama_failure: AtomicBool,
    changed_shares: AtomicBool,
    native_held: AtomicBool,
    extra_pool: AtomicBool,
    catalog_reads: AtomicUsize,
    nav_reads: AtomicUsize,
    targets: Mutex<Vec<String>>,
}
struct Fixture {
    server: MockServer,
    state: Arc<State>,
    network: Network,
}
impl Fixture {
    async fn new(network: Network) -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(State::default());
        Mock::given(method("GET"))
            .and(path("/tokens"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tokens":[
                {"chainId":network.chain_id(),"address":LONG,"symbol":"LONG"},
                {"chainId":network.chain_id(),"address":SHORT,"symbol":"USDC"},
                {"chainId":network.chain_id(),"address":GM,"symbol":"GM"},
                {"chainId":network.chain_id(),"address":GLV,"symbol":"GLV"}
            ]})))
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path("/prices/tickers")).respond_with(move |_: &Request| {
            let mode = observed.oracle_mode.load(Ordering::SeqCst);
            if mode == 3 { return ResponseTemplate::new(404); }
            let mut rows = Vec::new();
            for token in [LONG, SHORT] {
                if mode == 2 && token == LONG { continue; }
                rows.push(json!({"tokenAddress":token,"minPrice":"1000000000000","maxPrice":"1000100000000",
                    "timestamp": Timestamp::now().as_second() - if mode == 1 { 2000 } else { 0 }}));
            }
            ResponseTemplate::new(200).set_body_json(rows)
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path_regex("^/llama/prices/current/")).respond_with(move |r: &Request| {
            if observed.llama_failure.load(Ordering::SeqCst) { return ResponseTemplate::new(404); }
            let mut coins = serde_json::Map::new();
            for key in r.url.path().trim_start_matches("/llama/prices/current/").split(',') {
                // Deliberately wrong GM/GLV quotes must never supply pool NAV.
                coins.insert(key.into(),json!({"price":99,"decimals":18,"confidence":0.99,"timestamp":Timestamp::now().as_second()}));
            }
            ResponseTemplate::new(200).set_body_json(json!({"coins":coins}))
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("POST"))
            .and(path("/rpc"))
            .respond_with(move |r: &Request| rpc_response(r, &observed, network))
            .mount(&server)
            .await;
        Self {
            server,
            state,
            network,
        }
    }
    fn adapter(&self, enabled: bool) -> Arc<dyn ChainAdapter> {
        self.adapter_for_wallets(enabled, false)
    }
    fn adapter_for_wallets(&self, enabled: bool, second_wallet: bool) -> Arc<dyn ChainAdapter> {
        let base = self.server.uri();
        let chain = self.network.slug();
        let mut wallets =
            format!("[[wallets]]\nlabel='GMX fixture'\naddress='{WALLET}'\nchains=['{chain}']\n");
        if second_wallet {
            wallets.push_str(&format!("[[wallets]]\nlabel='Second wallet'\naddress='0x00000000000000000000000000000000000000bb'\nchains=['{chain}']\n"));
        }
        let text = format!(
            r#"{wallets}
[chains.{}]
rpc_url='{base}/rpc'
[chains.{}.tokens]
registry_url='{base}/tokens'
[chains.{}.prices]
api_url='{base}/llama'
[chains.{}.protocols]
gmx={enabled}
gmx_oracle_url='{base}'
aave=false
uniswap_v3=false
uniswap_v4=false
{}
"#,
            self.network.slug(),
            self.network.slug(),
            self.network.slug(),
            self.network.slug(),
            if self.network == Network::Arbitrum {
                "compound_v3=false\nmorpho=false"
            } else {
                ""
            }
        );
        let config: Config = toml::from_str(&text).unwrap();
        match &config.chains[self.network.slug()] {
            ChainSettings::Arbitrum(c) => {
                Arc::new(Arbitrum::new(c.clone(), config.tokens).unwrap())
            }
            ChainSettings::Avalanche(c) => {
                Arc::new(Avalanche::new(c.clone(), config.tokens).unwrap())
            }
            _ => unreachable!(),
        }
    }
}

#[tokio::test]
async fn market_and_glv_directory_pages_share_a_multicall_request() {
    for network in [Network::Arbitrum, Network::Avalanche] {
        let fixture = Fixture::new(network).await;
        let sources = fixture.adapter(true).read_sources(300).await;
        assert!(sources.iter().all(|(_, source)| source.is_ok()));
        let requests = fixture.server.received_requests().await.unwrap();
        let mut market_batches = 0;
        let mut glv_batches = 0;
        for request in requests.iter().filter(|r| r.url.path() == "/rpc") {
            let body: Value = request.body_json().unwrap();
            if body["method"] != "eth_call" {
                continue;
            }
            let bytes = hex::decode(body["params"][0]["data"].as_str().unwrap()).unwrap();
            let aggregate = Multicall3::aggregate3Call::abi_decode_validate(&bytes).unwrap();
            let market = aggregate
                .calls
                .iter()
                .any(|c| c.callData.starts_with(&Reader::getMarketsCall::SELECTOR));
            let glv = aggregate
                .calls
                .iter()
                .any(|c| c.callData.starts_with(&GlvReader::getGlvsCall::SELECTOR));
            if market {
                market_batches += 1;
                assert!(glv);
            }
            if glv {
                glv_batches += 1;
                assert!(market);
            }
        }
        assert_eq!((market_batches, glv_batches), (1, 1));
    }
}
fn rpc_response(r: &Request, state: &State, network: Network) -> ResponseTemplate {
    let body: Value = r.body_json().unwrap();
    let result = match body["method"].as_str().unwrap() {
        "eth_chainId" => json!(format!("0x{:x}", network.chain_id())),
        "eth_blockNumber" => json!("0x12c"),
        "eth_getBlockByNumber" => {
            let number = u64::from_str_radix(
                body["params"][0].as_str().unwrap().trim_start_matches("0x"),
                16,
            )
            .unwrap();
            json!({"number":format!("0x{number:x}"),"hash":format!("0x{number:064x}"),"timestamp":format!("0x{:x}", Timestamp::now().as_second())})
        }
        "eth_getLogs" => json!([]),
        "eth_call" => {
            assert_eq!(body["params"][1]["requireCanonical"], true);
            let number = u64::from_str_radix(
                body["params"][1]["blockHash"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("0x"),
                16,
            )
            .unwrap();
            assert_eq!(body["params"][0]["to"], MULTICALL);
            let data = hex::decode(body["params"][0]["data"].as_str().unwrap()).unwrap();
            let aggregate = Multicall3::aggregate3Call::abi_decode_validate(&data).unwrap();
            let rows = aggregate
                .calls
                .iter()
                .map(|c| {
                    let target = format!("{:#x}", c.target);
                    state.targets.lock().unwrap().push(target.clone());
                    let selector: [u8; 4] = c.callData[..4].try_into().unwrap();
                    let bytes = if selector == Multicall3::getChainIdCall::SELECTOR {
                        encoded::<Multicall3::getChainIdCall>(U256::from(network.chain_id()))
                    } else if selector == Multicall3::getBlockNumberCall::SELECTOR {
                        encoded::<Multicall3::getBlockNumberCall>(U256::from(
                            number + u64::from(state.wrong_block.load(Ordering::SeqCst)),
                        ))
                    } else if selector == ArbSys::arbBlockNumberCall::SELECTOR {
                        assert_eq!(target, ARBSYS);
                        encoded::<ArbSys::arbBlockNumberCall>(U256::from(
                            number + u64::from(state.wrong_block.load(Ordering::SeqCst)),
                        ))
                    } else if selector == DataStore::getAddressCountCall::SELECTOR {
                        let input =
                            DataStore::getAddressCountCall::abi_decode_validate(&c.callData)
                                .unwrap();
                        let count = if input.key == gmx::key("MARKET_LIST")
                            && state.extra_pool.load(Ordering::SeqCst)
                        {
                            2
                        } else {
                            1
                        };
                        encoded::<DataStore::getAddressCountCall>(U256::from(count))
                    } else if selector == Reader::getMarketsCall::SELECTOR {
                        state.catalog_reads.fetch_add(1, Ordering::SeqCst);
                        let mut markets = vec![market()];
                        if state.extra_pool.load(Ordering::SeqCst) {
                            let mut second = market();
                            second.marketToken = addr(GM2);
                            markets.push(second);
                        }
                        encoded::<Reader::getMarketsCall>(markets)
                    } else if selector == GlvReader::getGlvsCall::SELECTOR {
                        state.catalog_reads.fetch_add(1, Ordering::SeqCst);
                        encoded::<GlvReader::getGlvsCall>(vec![glv()])
                    } else if selector == ERC20::balanceOfCall::SELECTOR {
                        let amount = if state.empty.load(Ordering::SeqCst) {
                            0
                        } else if target == GM {
                            if state.changed_shares.load(Ordering::SeqCst) {
                                5
                            } else {
                                2
                            }
                        } else if target == GLV {
                            3
                        } else if target == GM2 && state.extra_pool.load(Ordering::SeqCst) {
                            1
                        } else {
                            0
                        };
                        encoded::<ERC20::balanceOfCall>(units(amount, 18))
                    } else if selector == Multicall3::getEthBalanceCall::SELECTOR {
                        encoded::<Multicall3::getEthBalanceCall>(
                            if state.native_held.load(Ordering::SeqCst) {
                                units(1, 18)
                            } else {
                                U256::ZERO
                            },
                        )
                    } else if selector == ERC20::decimalsCall::SELECTOR {
                        encoded::<ERC20::decimalsCall>(
                            if state.bad_decimals.load(Ordering::SeqCst) && target == GM {
                                6
                            } else {
                                18
                            },
                        )
                    } else if selector == Reader::getMarketCall::SELECTOR {
                        let mut m = market();
                        m.marketToken = Reader::getMarketCall::abi_decode_validate(&c.callData)
                            .unwrap()
                            .key;
                        if state.wrong_identity.load(Ordering::SeqCst) {
                            m.longToken = addr(SHORT);
                        }
                        encoded::<Reader::getMarketCall>(m)
                    } else if selector == GlvReader::getGlvInfoCall::SELECTOR {
                        encoded::<GlvReader::getGlvInfoCall>(GlvInfo {
                            glv: glv(),
                            markets: vec![addr(GM)],
                        })
                    } else if selector == Reader::getMarketTokenPriceCall::SELECTOR {
                        state.nav_reads.fetch_add(1, Ordering::SeqCst);
                        let input =
                            Reader::getMarketTokenPriceCall::abi_decode_validate(&c.callData)
                                .unwrap();
                        assert!(!input.maximize);
                        assert_eq!(input.pnlFactorType, gmx::key("MAX_PNL_FACTOR_FOR_TRADERS"));
                        assert_eq!(input.indexTokenPrice.min, U256::from(1_000_000_000_000_u64));
                        if state.nav_revert.load(Ordering::SeqCst) {
                            return CallResult {
                                success: false,
                                returnData: vec![].into(),
                            };
                        }
                        let price = I256::from_raw(units(2, 30));
                        encoded::<Reader::getMarketTokenPriceCall>(
                            Reader::getMarketTokenPriceReturn {
                                price: if state.negative_nav.load(Ordering::SeqCst) {
                                    -price
                                } else {
                                    price
                                },
                                poolValueInfo: PoolValueInfo::default(),
                            },
                        )
                    } else if selector == GlvReader::getGlvTokenPriceCall::SELECTOR {
                        state.nav_reads.fetch_add(1, Ordering::SeqCst);
                        let input =
                            GlvReader::getGlvTokenPriceCall::abi_decode_validate(&c.callData)
                                .unwrap();
                        assert!(!input.maximize);
                        assert_eq!(input.marketAddresses, vec![addr(GM)]);
                        assert_eq!(input.indexTokenPrices.len(), 1);
                        encoded::<GlvReader::getGlvTokenPriceCall>(
                            GlvReader::getGlvTokenPriceReturn {
                                price: units(4, 30),
                                value: units(400, 30),
                                supply: units(100, 18),
                            },
                        )
                    } else {
                        panic!("unexpected selector {selector:?} to {target}")
                    };
                    CallResult {
                        success: true,
                        returnData: bytes.into(),
                    }
                })
                .collect();
            json!(hex::encode_prefixed(encoded::<Multicall3::aggregate3Call>(
                rows
            )))
        }
        m => panic!("unexpected RPC {m}"),
    };
    ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result}))
}

#[tokio::test]
async fn gm_and_glv_share_nav_is_block_pinned_deduplicated_and_chain_scoped() {
    for network in [Network::Arbitrum, Network::Avalanche] {
        let f = Fixture::new(network).await;
        let adapter = f.adapter(true);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch(network.slug(), adapter.read_sources(300).await),
            "{:?}",
            p.errors
        );
        assert_eq!(p.total(), Decimal::from(16)); // 2 GM * $2 + 3 GLV * $4
        let source = &p.sources[&format!("{}/{WALLET}/GMX v2", network.slug())];
        assert_eq!(source.positions.len(), 2);
        assert!(source.positions.iter().all(|x| {
            x.components[0]
                .price_source
                .as_deref()
                .unwrap()
                .contains("GMX Reader")
        }));
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
        assert!(
            p.sources[&format!("{}/{WALLET}/Wallet", network.slug())]
                .positions
                .is_empty()
        );
        assert_eq!(f.state.nav_reads.load(Ordering::SeqCst), 2);
        let requests = f.server.received_requests().await.unwrap();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.url.path() == "/prices/tickers")
                .count(),
            1
        );
        assert!(requests.iter().all(|r| !r.url.path().contains("llama")));
    }
}

#[tokio::test]
async fn refresh_reuses_only_identities_and_rereads_shares_composition_nav_and_oracle() {
    let f = Fixture::new(Network::Arbitrum).await;
    let a = f.adapter(true);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("arbitrum", a.read_sources(300).await));
    f.state.changed_shares.store(true, Ordering::SeqCst);
    assert!(p.apply_batch("arbitrum", a.read_sources(400).await));
    assert_eq!(p.total(), Decimal::from(22));
    assert_eq!(f.state.catalog_reads.load(Ordering::SeqCst), 2);
    assert_eq!(f.state.nav_reads.load(Ordering::SeqCst), 4);
    assert!(p.sources.values().all(|s| s.state_cursor == Some(400)));
}

#[tokio::test]
async fn missing_stale_or_unavailable_oracle_keeps_claims_visible_without_generic_quote_fallback() {
    for mode in [1, 2, 3] {
        let f = Fixture::new(Network::Avalanche).await;
        f.state.oracle_mode.store(mode, Ordering::SeqCst);
        let mut p = Portfolio::default();
        assert!(p.apply_batch("avalanche", f.adapter(true).read_sources(300).await));
        let source = &p.sources[&format!("avalanche/{WALLET}/GMX v2")];
        assert_eq!(source.positions.len(), 2);
        assert!(
            source
                .positions
                .iter()
                .all(|p| p.net_usd.is_none() && p.valuation_error.is_some())
        );
        assert!(
            p.sources
                .values()
                .flat_map(|s| &s.positions)
                .any(|p| p.net_usd.is_none())
        );
        assert_eq!(f.state.nav_reads.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn negative_or_reverting_pool_nav_does_not_remove_other_pool_or_price_the_bad_claim() {
    for revert in [false, true] {
        let f = Fixture::new(Network::Avalanche).await;
        f.state.negative_nav.store(!revert, Ordering::SeqCst);
        f.state.nav_revert.store(revert, Ordering::SeqCst);
        let mut p = Portfolio::default();
        assert!(p.apply_batch("avalanche", f.adapter(true).read_sources(300).await));
        assert_eq!(p.total(), Decimal::from(12));
        let rows = &p.sources[&format!("avalanche/{WALLET}/GMX v2")].positions;
        assert!(rows.iter().find(|p| p.id == GM).unwrap().net_usd.is_none());
        assert!(rows.iter().find(|p| p.id == GLV).unwrap().net_usd.is_some());
    }
}

#[tokio::test]
async fn wrong_identity_or_block_retains_whole_previous_snapshot() {
    for network in [Network::Arbitrum, Network::Avalanche] {
        for wrong_block in [false, true] {
            let f = Fixture::new(network).await;
            let a = f.adapter(true);
            let mut p = Portfolio::default();
            assert!(p.apply_batch(network.slug(), a.read_sources(300).await));
            f.state.wrong_identity.store(!wrong_block, Ordering::SeqCst);
            f.state.wrong_block.store(wrong_block, Ordering::SeqCst);
            assert!(!p.apply_batch(network.slug(), a.read_sources(400).await));
            assert_eq!(p.total(), Decimal::from(16));
            assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
        }
    }
}

#[tokio::test]
async fn receipt_decimals_must_match_eighteen() {
    let f = Fixture::new(Network::Arbitrum).await;
    f.state.bad_decimals.store(true, Ordering::SeqCst);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("arbitrum", f.adapter(true).read_sources(300).await));
    assert_eq!(p.total(), Decimal::from(12));
    assert!(
        p.sources[&format!("arbitrum/{WALLET}/GMX v2")]
            .positions
            .iter()
            .find(|p| p.id == GM)
            .unwrap()
            .valuation_error
            .as_deref()
            .unwrap()
            .contains("decimals")
    );
}

#[tokio::test]
async fn empty_or_disabled_pools_make_no_oracle_or_nav_requests() {
    for enabled in [false, true] {
        let f = Fixture::new(Network::Avalanche).await;
        f.state.empty.store(true, Ordering::SeqCst);
        let mut p = Portfolio::default();
        assert!(p.apply_batch("avalanche", f.adapter(enabled).read_sources(300).await));
        assert!(p.sources.values().all(|s| s.source != "GMX v2"));
        assert_eq!(f.state.nav_reads.load(Ordering::SeqCst), 0);
        assert!(
            f.server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| r.url.path() != "/prices/tickers")
        );
        if !enabled {
            assert_eq!(f.state.catalog_reads.load(Ordering::SeqCst), 0);
        }
    }
}

#[test]
fn only_arbitrum_and_avalanche_expose_gmx_with_chain_specific_defaults() {
    for chain in ["arbitrum", "avalanche"] {
        let c: Config = toml::from_str(&format!(
            "[[wallets]]\naddress='{WALLET}'\nlabel='fixture'\nchains = [\"{chain}\"]\n\n[chains.{chain}]\n"
        ))
        .unwrap();
        match &c.chains[chain] {
            ChainSettings::Arbitrum(c) => {
                assert!(c.protocols.gmx);
                assert!(c.protocols.gmx_oracle_url.contains("arbitrum-"));
            }
            ChainSettings::Avalanche(c) => {
                assert!(c.protocols.gmx);
                assert!(c.protocols.gmx_oracle_url.contains("avalanche-"));
            }
            _ => unreachable!(),
        }
    }
    assert!(gmx::deployment(Network::Ethereum).is_none());
    assert!(gmx::deployment(Network::Base).is_none());
    assert_ne!(gmx::key("MARKET_LIST"), B256::ZERO);
}

#[tokio::test]
async fn generic_price_service_failure_cannot_discard_valid_gmx_nav() {
    let f = Fixture::new(Network::Avalanche).await;
    f.state.native_held.store(true, Ordering::SeqCst);
    f.state.llama_failure.store(true, Ordering::SeqCst);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("avalanche", f.adapter(true).read_sources(300).await));
    assert_eq!(p.total(), Decimal::from(16));
    let source = &p.sources[&format!("avalanche/{WALLET}/GMX v2")];
    assert!(source.positions.iter().all(|p| p.net_usd.is_some()));
    assert!(p.incomplete());
}

#[tokio::test]
async fn shared_pools_across_wallets_reuse_nav_without_merging_share_balances() {
    let f = Fixture::new(Network::Arbitrum).await;
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch(
            "arbitrum",
            f.adapter_for_wallets(true, true).read_sources(300).await
        ),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), Decimal::from(32));
    assert_eq!(f.state.nav_reads.load(Ordering::SeqCst), 2);
    assert_eq!(
        p.sources.values().filter(|s| s.source == "GMX v2").count(),
        2
    );
}

#[tokio::test]
async fn directory_growth_discovers_new_pool_shares_without_a_session_restart() {
    let f = Fixture::new(Network::Avalanche).await;
    let adapter = f.adapter(true);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("avalanche", adapter.read_sources(300).await));
    f.state.extra_pool.store(true, Ordering::SeqCst);
    assert!(
        p.apply_batch("avalanche", adapter.read_sources(400).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), Decimal::from(18));
    assert_eq!(f.state.catalog_reads.load(Ordering::SeqCst), 4);
    assert_eq!(f.state.nav_reads.load(Ordering::SeqCst), 5);
    assert!(
        p.sources[&format!("avalanche/{WALLET}/GMX v2")]
            .positions
            .iter()
            .any(|p| p.id == GM2)
    );
}
