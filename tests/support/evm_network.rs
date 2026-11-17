use alloy_primitives::{
    Address, B256, U256,
    aliases::{I24, U24, U160},
    hex, keccak256,
};
use alloy_sol_types::{SolCall, SolValue};
use crypto_portfolio_tui::{
    chains::{
        arbitrum::Arbitrum,
        avalanche::Avalanche,
        base::Base,
        bsc::Bsc,
        evm::{
            abi::{ARBSYS, ArbSys, CallResult, ERC20, MULTICALL, Multicall3},
            network::Network,
            protocols::{
                aave::{DataProvider, LendingPool, ReserveToken},
                compound::{AssetInfo, Comet},
                morpho::{Blue, FactoryV1, FactoryV2, MarketParams, MarketState},
                uniswap::PositionManager,
                uniswap_v4::{PoolKey, PositionManagerV4, StateView},
                vaults::Vault,
            },
        },
        monad::Monad,
        robinhood::Robinhood,
    },
    config::{ChainSettings, Config},
    tracker::ChainAdapter,
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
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

pub const WALLET: &str = "0x00000000000000000000000000000000000000aa";
pub const TOKEN: &str = "0x1111111111111111111111111111111111111111";
pub const ETH_ONLY: &str = "0x2222222222222222222222222222222222222222";
pub const USDC: &str = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
pub const ATOKEN: &str = "0x4444444444444444444444444444444444444444";
pub const VAULT: &str = "0x5555555555555555555555555555555555555555";

pub fn morpho_market_params() -> MarketParams {
    MarketParams {
        loanToken: addr(USDC),
        collateralToken: addr(TOKEN),
        oracle: Address::ZERO,
        irm: Address::ZERO,
        lltv: U256::from(625_000_000_000_000_000_u64),
    }
}

fn addr(value: &str) -> Address {
    Address::from_str(value).unwrap()
}
fn encoded<T: SolCall>(value: T::Return) -> Vec<u8> {
    T::abi_encode_returns(&value)
}
pub fn amount(value: &str) -> Decimal {
    Decimal::from_str(value).unwrap()
}
fn pool_key(network: Network) -> PoolKey {
    PoolKey {
        currency0: if network != Network::Base {
            Address::ZERO
        } else {
            addr(TOKEN)
        },
        currency1: addr(USDC),
        fee: U24::from(3000),
        tickSpacing: I24::try_from(60).unwrap(),
        hooks: Address::ZERO,
    }
}
fn pool_id(network: Network) -> B256 {
    keccak256(pool_key(network).abi_encode())
}

pub struct State {
    network: Network,
    pub targets: Mutex<BTreeSet<String>>,
    pub quotes: Mutex<BTreeSet<String>>,
    pub wrong_chain: AtomicBool,
    pub wrong_block: AtomicBool,
    pub arb_unavailable: AtomicBool,
    pub compound_active: AtomicBool,
    pub missing_compound_quote: AtomicBool,
    pub reorg: AtomicBool,
    pub bad_query_logs: AtomicBool,
    pub bad_factory: AtomicBool,
    pub legacy_morpho_vault: AtomicBool,
    pub morpho_api_error: AtomicUsize,
    aave: AtomicBool,
    pub morpho: AtomicBool,
    pub missing_quote: AtomicBool,
    pub index_unavailable: AtomicBool,
    pub multicall_limit: AtomicUsize,
    pub metadata_delay_ms: AtomicUsize,
}

impl State {
    fn new(network: Network) -> Self {
        Self {
            network,
            targets: Mutex::default(),
            quotes: Mutex::default(),
            wrong_chain: AtomicBool::new(false),
            wrong_block: AtomicBool::new(false),
            arb_unavailable: AtomicBool::new(false),
            compound_active: AtomicBool::new(false),
            missing_compound_quote: AtomicBool::new(false),
            reorg: AtomicBool::new(false),
            bad_query_logs: AtomicBool::new(false),
            bad_factory: AtomicBool::new(false),
            legacy_morpho_vault: AtomicBool::new(false),
            morpho_api_error: AtomicUsize::new(0),
            aave: AtomicBool::new(false),
            morpho: AtomicBool::new(false),
            missing_quote: AtomicBool::new(false),
            index_unavailable: AtomicBool::new(false),
            multicall_limit: AtomicUsize::new(3),
            metadata_delay_ms: AtomicUsize::new(0),
        }
    }
}

pub struct Fixture {
    pub server: MockServer,
    pub state: Arc<State>,
}

impl Fixture {
    pub async fn for_network(network: Network) -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(State::new(network));
        let tokens = if network == Network::Robinhood {
            json!({"assets":[
                {"tokenSymbol":"ROBINHOOD-TOKEN","currentMultiplier":"7.5","deployments":[{"chainId":4663,"contractAddress":TOKEN},{"chainId":1,"contractAddress":ETH_ONLY}]},
                {"tokenSymbol":"USDC","deployments":[{"chainId":4663,"contractAddress":USDC}]},
                {"tokenSymbol":"Morpho receipt","deployments":[{"chainId":4663,"contractAddress":VAULT}]}
            ]})
        } else {
            json!({"tokens":[
                {"chainId":143,"address":"0x0000000000000000000000000000000000000000","symbol":"MON"},
                {"chainId":1,"address":TOKEN,"symbol":"ETH-TOKEN"},
                {"chainId":network.chain_id(),"address":TOKEN,"symbol":format!("{}-TOKEN",network.slug().to_uppercase())},
                {"chainId":1,"address":ETH_ONLY,"symbol":"ETH-ONLY"},
                {"chainId":network.chain_id(),"address":USDC,"symbol":"USDC"},
                {"chainId":network.chain_id(),"address":ATOKEN,"symbol":"aUSDC"},
                {"chainId":network.chain_id(),"address":VAULT,"symbol":"Morpho receipt"}
            ]})
        };
        Mock::given(method("GET"))
            .and(path("/tokens"))
            .respond_with(ResponseTemplate::new(200).set_body_json(tokens))
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path_regex("^/prices/current/")).respond_with(move |r:&Request| {
            let mut coins=serde_json::Map::new();
            for key in r.url.path().trim_start_matches("/prices/current/").split(',') {
                observed.quotes.lock().unwrap().insert(key.into());
                if observed.missing_quote.load(Ordering::SeqCst) && key==format!("{}:{TOKEN}", network.token_price_namespace()) {continue;}
                let compound_base = network.compound_markets().iter().find(|m|m.id=="usdc").map(|m|m.base);
                if observed.missing_compound_quote.load(Ordering::SeqCst) && compound_base.is_some_and(|base|key==format!("{}:{base}",network.token_price_namespace())) {continue;}
                let (price,decimals)=if key==network.native_price_key() { (if network==Network::Monad {0.02} else if network==Network::Bsc {500.0} else if network==Network::Avalanche {10.0} else {2000.0},18) }
                    else if key=="coingecko:ethereum" {(2000.0,18)}
                    else if key==format!("{}:{TOKEN}", network.token_price_namespace()) {(3.0,18)}
                    else if key==format!("ethereum:{TOKEN}") {(99.0,18)}
                    else if key==format!("{}:{USDC}",network.token_price_namespace()) || compound_base.is_some_and(|base|key==format!("{}:{base}",network.token_price_namespace())) {(1.0,6)}
                    else {panic!("Unexpected price identity {key}")};
                coins.insert(key.into(),json!({"price":price,"decimals":decimals,"confidence":0.99,"timestamp":Timestamp::now().as_second()}));
            }
            coins.insert("coingecko:ethereum".into(),json!({"price":2000,"decimals":18,"confidence":0.99,"timestamp":Timestamp::now().as_second()}));
            // A quote from another chain cannot fill a missing network quote.
            coins.insert(format!("ethereum:{TOKEN}"),json!({"price":999,"decimals":18,"confidence":0.99,"timestamp":Timestamp::now().as_second()}));
            ResponseTemplate::new(200).set_body_json(json!({"coins":coins}))
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path(format!("/index/tokens/{}/instances",network.v4_manager()))).respond_with(move |r:&Request| {
            if observed.index_unavailable.load(Ordering::SeqCst) { return ResponseTemplate::new(403); }
            assert_eq!(r.url.query_pairs().find(|(k,_)|k=="holder_address_hash").unwrap().1,WALLET);
            ResponseTemplate::new(200).set_body_json(json!({"items":[{"id":"9","usd_value":"999999999999"}],"next_page_params":null}))
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("POST")).and(path("/morpho")).respond_with(move |r:&Request| {
            let v:Value=r.body_json().unwrap();
            let query = v["query"].as_str().unwrap();
            assert!(query.contains(&format!("chainId:{}",network.chain_id())));
            if network == Network::Bsc {
                assert!(!query.contains("vaultV2Positions"));
            }
            match observed.morpho_api_error.load(Ordering::SeqCst) {
                1 => return ResponseTemplate::new(200).set_body_json(json!({"data":null,"errors":[{"status":"BAD_USER_INPUT","message":format!("unsupported chainId \"{}\"",network.chain_id())}]})),
                2 => return ResponseTemplate::new(200).set_body_json(json!({"data":null,"errors":[{"status":"GRAPHQL_VALIDATION_FAILED","message":"schema changed"}]})),
                _ => {}
            }
            let vault = json!([{"vault":{"address":VAULT,"listed":true}}]);
            let mut user = json!({"address":WALLET,"marketPositions":[],"vaultPositions":[]});
            if network != Network::Bsc {
                user["vaultV2Positions"] = json!([]);
            }
            if network == Network::Robinhood {
                user["vaultV2Positions"] = vault;
            } else {
                user["vaultPositions"] = vault;
            }
            ResponseTemplate::new(200).set_body_json(json!({"data":{"userByAddress":user}}))
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("POST"))
            .and(path_regex("^/(rpc|eth-rpc)$"))
            .respond_with(move |r: &Request| rpc_response(r, &observed))
            .mount(&server)
            .await;
        Self { server, state }
    }

    pub fn config(&self) -> Config {
        let url = self.server.uri();
        let slug = self.state.network.slug();
        let gmx = if matches!(self.state.network, Network::Arbitrum | Network::Avalanche) {
            "gmx=false"
        } else {
            ""
        };
        let monad = if self.state.network == Network::Monad {
            "neverland=false\ncurvance=false\nstaking=false"
        } else {
            ""
        };
        let bsc = if self.state.network == Network::Bsc {
            "venus=false\npancakeswap_v3=false"
        } else {
            ""
        };
        let aave = if self.state.network == Network::Robinhood {
            ""
        } else {
            "aave=false"
        };
        let compound = if matches!(self.state.network, Network::Base | Network::Arbitrum) {
            "compound_v3=false"
        } else {
            ""
        };
        let morpho = if self.state.network == Network::Avalanche {
            String::new()
        } else {
            format!("morpho=false\nmorpho_api_url=\"{url}/morpho\"")
        };
        toml::from_str(&format!(
            r#"[[wallets]]
label="EVM sample"
address="{WALLET}"
chains = ["{slug}"]


[chains.{slug}]
rpc_url="{url}/rpc"
multicall_batch_size=3
[chains.{slug}.tokens]
registry_url="{url}/tokens"
[chains.{slug}.prices]
api_url="{url}"
[chains.{slug}.protocols]
{gmx}
{compound}
{monad}
{bsc}
{aave}
{morpho}
uniswap_v3=false
uniswap_v4=false
uniswap_v4_indexer_url="{url}/index"
"#
        ))
        .unwrap()
    }

    pub fn adapter(&self, protocols: bool) -> Arc<dyn ChainAdapter> {
        let mut config = self.config();
        self.state.aave.store(
            protocols && self.state.network != Network::Robinhood,
            Ordering::SeqCst,
        );
        self.state.morpho.store(
            protocols && self.state.network != Network::Avalanche,
            Ordering::SeqCst,
        );
        match config.chains.get_mut(self.state.network.slug()).unwrap() {
            ChainSettings::Avalanche(chain) => {
                chain.protocols.gmx = false;
                chain.protocols.aave = protocols;
                chain.protocols.uniswap_v3 = protocols;
                chain.protocols.uniswap_v4 = protocols;
                Arc::new(Avalanche::new(chain.clone(), config.tokens).unwrap())
            }
            ChainSettings::Arbitrum(chain) => {
                chain.protocols.gmx = false;
                chain.protocols.aave = protocols;
                chain.protocols.compound_v3 = protocols;
                chain.protocols.morpho = protocols;
                chain.protocols.uniswap_v3 = protocols;
                chain.protocols.uniswap_v4 = protocols;
                Arc::new(Arbitrum::new(chain.clone(), config.tokens).unwrap())
            }
            ChainSettings::Base(chain) => {
                chain.protocols.aave = protocols;
                chain.protocols.compound_v3 = protocols;
                chain.protocols.morpho = protocols;
                chain.protocols.uniswap_v3 = protocols;
                chain.protocols.uniswap_v4 = protocols;
                Arc::new(Base::new(chain.clone(), config.tokens).unwrap())
            }
            ChainSettings::Bsc(chain) => {
                chain.protocols.aave = protocols;
                chain.protocols.morpho = protocols;
                chain.protocols.uniswap_v3 = protocols;
                chain.protocols.uniswap_v4 = protocols;
                Arc::new(Bsc::new(chain.clone(), config.tokens).unwrap())
            }
            ChainSettings::Robinhood(chain) => {
                chain.protocols.morpho = protocols;
                chain.protocols.uniswap_v3 = protocols;
                chain.protocols.uniswap_v4 = protocols;
                Arc::new(Robinhood::new(chain.clone(), config.tokens).unwrap())
            }
            ChainSettings::Monad(chain) => {
                chain.protocols.aave = protocols;
                chain.protocols.morpho = protocols;
                chain.protocols.uniswap_v3 = protocols;
                chain.protocols.uniswap_v4 = protocols;
                Arc::new(Monad::new(chain.clone(), config.tokens).unwrap())
            }
            _ => panic!("Unsupported fixture network"),
        }
    }
}

fn rpc_response(request: &Request, state: &State) -> ResponseTemplate {
    let network = state.network;
    let body: Value = request.body_json().unwrap();
    let params = &body["params"];
    let chain = if request.url.path() == "/eth-rpc" {
        1
    } else {
        network.chain_id()
    };
    let result = match body["method"].as_str().unwrap() {
        "eth_chainId" => json!(format!("0x{chain:x}")),
        "eth_blockNumber" => json!("0x12c"),
        "eth_getBlockByNumber" => {
            let number =
                u64::from_str_radix(params[0].as_str().unwrap().trim_start_matches("0x"), 16)
                    .unwrap();
            let hash = if state.reorg.load(Ordering::SeqCst) {
                number + 1
            } else {
                number
            };
            json!({"number":format!("0x{number:x}"),"hash":format!("0x{hash:064x}"),"timestamp":format!("0x{:x}",Timestamp::now().as_second())})
        }
        "eth_queryLogs" => {
            assert_eq!(network, Network::Monad);
            let reference = |number: u64| {
                json!({"number":format!("0x{number:x}"),
                "hash":format!("0x{number:064x}"),"parentHash":format!("0x{:064x}",number-1)})
            };
            let from = u64::from_str_radix(
                params[0]["fromBlock"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("0x"),
                16,
            )
            .unwrap();
            let to = u64::from_str_radix(
                params[0]["toBlock"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("0x"),
                16,
            )
            .unwrap();
            let mut end = reference(to);
            if state.bad_query_logs.load(Ordering::SeqCst) {
                end["hash"] = json!(format!("0x{:064x}", to + 1));
            }
            json!({"fromBlock":reference(from),"toBlock":end,"cursorBlock":reference(to),"data":{"logs":[]}})
        }
        "eth_getLogs" => json!([]),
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
            let batch = Multicall3::aggregate3Call::abi_decode_validate(
                &hex::decode(params[0]["data"].as_str().unwrap()).unwrap(),
            )
            .unwrap();
            assert!(batch.calls.len() <= state.multicall_limit.load(Ordering::SeqCst) + 2);
            let results = batch
                .calls
                .iter()
                .map(|call| {
                    let target = format!("{:#x}", call.target);
                    state.targets.lock().unwrap().insert(target.clone());
                    let selector = &call.callData[..4];
                    let data = if target == ARBSYS {
                        assert!(network.uses_arbitrum_block_numbers());
                        assert_eq!(selector, ArbSys::arbBlockNumberCall::SELECTOR);
                        if state.arb_unavailable.load(Ordering::SeqCst) {
                            return CallResult {
                                success: false,
                                returnData: Vec::new().into(),
                            };
                        }
                        encoded::<ArbSys::arbBlockNumberCall>(U256::from(
                            if state.wrong_block.load(Ordering::SeqCst) {
                                42
                            } else {
                                block
                            },
                        ))
                    } else if target == MULTICALL
                        && selector == Multicall3::getChainIdCall::SELECTOR
                    {
                        encoded::<Multicall3::getChainIdCall>(U256::from(
                            if state.wrong_chain.load(Ordering::SeqCst) {
                                1
                            } else {
                                chain
                            },
                        ))
                    } else if target == MULTICALL
                        && selector == Multicall3::getBlockNumberCall::SELECTOR
                    {
                        assert!(
                            !network.uses_arbitrum_block_numbers(),
                            "Arbitrum chains must use the L2 precompile, not parent block.number"
                        );
                        encoded::<Multicall3::getBlockNumberCall>(U256::from(
                            block + u64::from(state.wrong_block.load(Ordering::SeqCst)),
                        ))
                    } else if target == MULTICALL {
                        encoded::<Multicall3::getEthBalanceCall>(U256::from(
                            2_000_000_000_000_000_000_u64,
                        ))
                    } else if target == network.v4_manager() {
                        v4_manager(selector, &call.callData, state)
                    } else if target == network.v4_state_view() {
                        v4_view(selector, &call.callData, network)
                    } else if target == network.v3_manager() {
                        if selector == PositionManager::factoryCall::SELECTOR {
                            encoded::<PositionManager::factoryCall>(
                                if network == Network::Avalanche
                                    && state.bad_factory.load(Ordering::SeqCst)
                                {
                                    addr("0x1f98431c8ad98523631ae4a59f267346ea31f984")
                                } else {
                                    addr(network.v3_factory())
                                },
                            )
                        } else {
                            encoded::<PositionManager::balanceOfCall>(U256::ZERO)
                        }
                    } else if network
                        .aave_markets()
                        .iter()
                        .any(|m| m.provider == target || m.pool == target)
                    {
                        aave_call(selector, network, &target)
                    } else if let Some(market) = network
                        .compound_markets()
                        .iter()
                        .find(|m| m.comet == target)
                    {
                        let active =
                            state.compound_active.load(Ordering::SeqCst) && market.id == "usdc";
                        if selector == Comet::baseTokenCall::SELECTOR {
                            encoded::<Comet::baseTokenCall>(addr(market.base))
                        } else if selector == Comet::numAssetsCall::SELECTOR {
                            encoded::<Comet::numAssetsCall>(u8::from(active))
                        } else if selector == Comet::getAssetInfoCall::SELECTOR {
                            assert!(active);
                            encoded::<Comet::getAssetInfoCall>(AssetInfo {
                                offset: 0,
                                asset: addr(TOKEN),
                                priceFeed: Address::repeat_byte(8),
                                scale: 1_000_000_000_000_000_000,
                                borrowCollateralFactor: 800_000_000_000_000_000,
                                liquidateCollateralFactor: 850_000_000_000_000_000,
                                liquidationFactor: 900_000_000_000_000_000,
                                supplyCap: 1_000_000_000_000_000_000_000,
                            })
                        } else if selector == Comet::balanceOfCall::SELECTOR {
                            encoded::<Comet::balanceOfCall>(U256::ZERO)
                        } else if selector == Comet::borrowBalanceOfCall::SELECTOR {
                            encoded::<Comet::borrowBalanceOfCall>(U256::from(20_000_000))
                        } else if selector == Comet::collateralBalanceOfCall::SELECTOR {
                            encoded::<Comet::collateralBalanceOfCall>(10_000_000_000_000_000_000)
                        } else {
                            assert_eq!(selector, Comet::userBasicCall::SELECTOR);
                            encoded::<Comet::userBasicCall>(Comet::userBasicReturn {
                                principal: if active {
                                    (-20_000_000_i32).try_into().unwrap()
                                } else {
                                    Default::default()
                                },
                                baseTrackingIndex: 0,
                                baseTrackingAccrued: 0,
                                assetsIn: u16::from(active),
                                reserved: 0,
                            })
                        }
                    } else if Some(target.as_str()) == network.morpho_core() {
                        match <[u8; 4]>::try_from(selector).unwrap() {
                            Blue::feeRecipientCall::SELECTOR => {
                                encoded::<Blue::feeRecipientCall>(Address::repeat_byte(9))
                            }
                            Blue::idToMarketParamsCall::SELECTOR => {
                                encoded::<Blue::idToMarketParamsCall>(morpho_market_params())
                            }
                            Blue::marketCall::SELECTOR => {
                                encoded::<Blue::marketCall>(MarketState {
                                    totalSupplyAssets: 20_000_000,
                                    totalSupplyShares: 20_000_000_000_000,
                                    totalBorrowAssets: 9_999_999,
                                    totalBorrowShares: 9_999_999_000_000,
                                    lastUpdate: 1,
                                    fee: 0,
                                })
                            }
                            Blue::positionCall::SELECTOR => {
                                let query = Blue::positionCall::abi_decode_validate(&call.callData)
                                    .unwrap();
                                assert_eq!(query.user, addr(WALLET));
                                encoded::<Blue::positionCall>(Blue::positionReturn {
                                    supplyShares: U256::ZERO,
                                    borrowShares: 5_000_000_000_000,
                                    collateral: 2_000_000_000_000_000_000,
                                })
                            }
                            _ => panic!("Unexpected Morpho Blue selector"),
                        }
                    } else if Some(target.as_str()) == network.morpho_v1() {
                        let vault =
                            FactoryV1::isMetaMorphoCall::abi_decode_validate(&call.callData)
                                .unwrap()
                                .vault;
                        encoded::<FactoryV1::isMetaMorphoCall>(
                            vault == addr(VAULT)
                                && !state.legacy_morpho_vault.load(Ordering::SeqCst)
                                && !state.bad_factory.load(Ordering::SeqCst),
                        )
                    } else if network == Network::Base
                        && target == "0xa9c3d3a366466fa809d1ae982fb2c46e5fc41101"
                    {
                        let vault =
                            FactoryV1::isMetaMorphoCall::abi_decode_validate(&call.callData)
                                .unwrap()
                                .vault;
                        encoded::<FactoryV1::isMetaMorphoCall>(
                            vault == addr(VAULT)
                                && state.legacy_morpho_vault.load(Ordering::SeqCst)
                                && !state.bad_factory.load(Ordering::SeqCst),
                        )
                    } else if Some(target.as_str()) == network.morpho_v2() {
                        let vault = FactoryV2::isVaultV2Call::abi_decode_validate(&call.callData)
                            .unwrap()
                            .vault;
                        encoded::<FactoryV2::isVaultV2Call>(
                            network == Network::Robinhood
                                && vault == addr(VAULT)
                                && !state.bad_factory.load(Ordering::SeqCst),
                        )
                    } else if target == VAULT && selector == Vault::assetCall::SELECTOR {
                        encoded::<Vault::assetCall>(addr(USDC))
                    } else if target == VAULT && selector == Vault::convertToAssetsCall::SELECTOR {
                        encoded::<Vault::convertToAssetsCall>(U256::from(7_000_000))
                    } else if target == VAULT && selector == Vault::maxWithdrawCall::SELECTOR {
                        encoded::<Vault::maxWithdrawCall>(U256::from(7_000_000))
                    } else if selector == ERC20::balanceOfCall::SELECTOR {
                        assert!(
                            chain == 1 || target != ETH_ONLY,
                            "Ethereum token leaked into another network"
                        );
                        let balance = match target.as_str() {
                            TOKEN => 2_000_000_000_000_000_000_u64,
                            USDC if chain == network.chain_id() => 100_000_000,
                            ATOKEN if state.aave.load(Ordering::SeqCst) => 50_000_000,
                            VAULT if state.morpho.load(Ordering::SeqCst) => {
                                7_000_000_000_000_000_000
                            }
                            _ => 0,
                        };
                        encoded::<ERC20::balanceOfCall>(U256::from(balance))
                    } else if selector == ERC20::decimalsCall::SELECTOR {
                        encoded::<ERC20::decimalsCall>(
                            if target == USDC
                                || network
                                    .compound_markets()
                                    .iter()
                                    .any(|m| m.id == "usdc" && m.base == target)
                            {
                                6
                            } else {
                                18
                            },
                        )
                    } else if selector == ERC20::symbolCall::SELECTOR {
                        encoded::<ERC20::symbolCall>("BASE-ASSET".into())
                    } else {
                        panic!("Unexpected call to {target}: {}", hex::encode(selector))
                    };
                    CallResult {
                        success: true,
                        returnData: data.into(),
                    }
                })
                .collect::<Vec<_>>();
            json!(hex::encode_prefixed(
                Multicall3::aggregate3Call::abi_encode_returns(&results)
            ))
        }
        _ => panic!("Unexpected EVM RPC method"),
    };
    let metadata = body["method"] == "eth_call"
        && hex::decode(params[0]["data"].as_str().unwrap())
            .ok()
            .and_then(|data| Multicall3::aggregate3Call::abi_decode_validate(&data).ok())
            .is_some_and(|batch| {
                batch
                    .calls
                    .iter()
                    .any(|call| call.callData.starts_with(&ERC20::decimalsCall::SELECTOR))
            });
    let delay = if metadata {
        state.metadata_delay_ms.load(Ordering::SeqCst)
    } else {
        0
    };
    ResponseTemplate::new(200)
        .set_delay(std::time::Duration::from_millis(delay as u64))
        .set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result}))
}

fn aave_call(selector: &[u8], network: Network, target: &str) -> Vec<u8> {
    let market = network
        .aave_markets()
        .iter()
        .find(|m| m.provider == target || m.pool == target)
        .unwrap();
    if selector == DataProvider::ADDRESSES_PROVIDERCall::SELECTOR {
        encoded::<DataProvider::ADDRESSES_PROVIDERCall>(addr(market.addresses_provider))
    } else if selector == DataProvider::getAllReservesTokensCall::SELECTOR {
        encoded::<DataProvider::getAllReservesTokensCall>(vec![ReserveToken {
            symbol: "USDC".into(),
            tokenAddress: addr(USDC),
        }])
    } else if selector == DataProvider::getAllATokensCall::SELECTOR {
        encoded::<DataProvider::getAllATokensCall>(vec![ReserveToken {
            symbol: "aUSDC".into(),
            tokenAddress: addr(ATOKEN),
        }])
    } else if selector == LendingPool::getUserConfigurationCall::SELECTOR {
        encoded::<LendingPool::getUserConfigurationCall>(U256::from(3))
    } else if selector == LendingPool::getReserveAddressByIdCall::SELECTOR {
        encoded::<LendingPool::getReserveAddressByIdCall>(addr(USDC))
    } else if selector == LendingPool::getUserAccountDataCall::SELECTOR {
        encoded::<LendingPool::getUserAccountDataCall>(LendingPool::getUserAccountDataReturn {
            totalCollateralBase: U256::from(5_000_000_000_u64),
            totalDebtBase: U256::from(2_000_000_000_u64),
            availableBorrowsBase: U256::ZERO,
            currentLiquidationThreshold: U256::from(8500),
            ltv: U256::from(8000),
            healthFactor: U256::from(2_000_000_000_000_000_000_u64),
        })
    } else if selector == DataProvider::getReserveTokensAddressesCall::SELECTOR {
        encoded::<DataProvider::getReserveTokensAddressesCall>(
            DataProvider::getReserveTokensAddressesReturn {
                aTokenAddress: addr(ATOKEN),
                stableDebtTokenAddress: Address::ZERO,
                variableDebtTokenAddress: Address::repeat_byte(9),
            },
        )
    } else {
        assert_eq!(selector, DataProvider::getUserReserveDataCall::SELECTOR);
        encoded::<DataProvider::getUserReserveDataCall>(DataProvider::getUserReserveDataReturn {
            currentATokenBalance: U256::from(50_000_000),
            currentStableDebt: U256::ZERO,
            currentVariableDebt: U256::from(20_000_000),
            principalStableDebt: U256::ZERO,
            scaledVariableDebt: U256::ZERO,
            stableBorrowRate: U256::ZERO,
            liquidityRate: U256::ZERO,
            stableRateLastUpdated: Default::default(),
            usageAsCollateralEnabled: true,
        })
    }
}

fn v4_manager(selector: &[u8], data: &[u8], state: &State) -> Vec<u8> {
    let network = state.network;
    if selector == PositionManagerV4::poolManagerCall::SELECTOR {
        encoded::<PositionManagerV4::poolManagerCall>(if state.bad_factory.load(Ordering::SeqCst) {
            Address::ZERO
        } else {
            addr(network.v4_pool_manager())
        })
    } else if selector == PositionManagerV4::balanceOfCall::SELECTOR {
        encoded::<PositionManagerV4::balanceOfCall>(U256::from(1))
    } else if selector == PositionManagerV4::ownerOfCall::SELECTOR {
        encoded::<PositionManagerV4::ownerOfCall>(addr(WALLET))
    } else {
        assert_eq!(
            PositionManagerV4::getPoolAndPositionInfoCall::abi_decode_validate(data)
                .unwrap()
                .tokenId,
            U256::from(9)
        );
        let mut info = pool_id(network).0;
        info[25..].copy_from_slice(&[0, 0, 60, 255, 255, 196, 0]);
        encoded::<PositionManagerV4::getPoolAndPositionInfoCall>(
            PositionManagerV4::getPoolAndPositionInfoReturn {
                poolKey: pool_key(network),
                info: U256::from_be_bytes(info),
            },
        )
    }
}

fn v4_view(selector: &[u8], data: &[u8], network: Network) -> Vec<u8> {
    if selector == StateView::poolManagerCall::SELECTOR {
        encoded::<StateView::poolManagerCall>(addr(network.v4_pool_manager()))
    } else if selector == StateView::getSlot0Call::SELECTOR {
        encoded::<StateView::getSlot0Call>(StateView::getSlot0Return {
            sqrtPriceX96: U160::from(1) << 96,
            tick: I24::ZERO,
            protocolFee: U24::ZERO,
            lpFee: U24::from(3000),
        })
    } else if selector == StateView::getFeeGrowthInsideCall::SELECTOR {
        encoded::<StateView::getFeeGrowthInsideCall>(StateView::getFeeGrowthInsideReturn {
            feeGrowthInside0X128: U256::from(3) << 128,
            feeGrowthInside1X128: U256::from(2) << 128,
        })
    } else {
        let query = StateView::getPositionInfoCall::abi_decode_validate(data).unwrap();
        let expected = keccak256(
            hex::decode(format!(
                "{}ffffc400003c{:064x}",
                network.v4_manager().trim_start_matches("0x"),
                9
            ))
            .unwrap(),
        );
        assert_eq!(
            query.positionId, expected,
            "V4 position salt must use this network's manager"
        );
        assert_eq!(query.poolId, pool_id(network));
        encoded::<StateView::getPositionInfoCall>(StateView::getPositionInfoReturn {
            liquidity: 1_000_000,
            feeGrowthInside0LastX128: U256::ZERO,
            feeGrowthInside1LastX128: U256::ZERO,
        })
    }
}
