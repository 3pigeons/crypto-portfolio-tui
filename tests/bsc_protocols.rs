use alloy_primitives::{
    Address, U256,
    aliases::{I24, U24, U160},
    hex,
};
use alloy_sol_types::SolCall;
use crypto_portfolio_tui::{
    chains::{
        bsc::{Bsc, deployments},
        evm::{
            abi::{Call3, CallResult, ERC20, MULTICALL, Multicall3},
            protocols::{
                uniswap::{FactoryV3, MasterChefV3, PancakePoolV3, PoolV3, PositionManager},
                venus::{Comptroller, PoolRegistry, VToken, VaiController, VenusPool},
            },
        },
    },
    config::{ChainSettings, Config, TokenFilter},
    model::Portfolio,
    tracker::ChainAdapter,
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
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
const USD: &str = "0x1111111111111111111111111111111111111111";
const WBNB: &str = "0xbb4cdb9cbd36b01bd1cbaebf2de08d9173bc095c";
const V_USD: &str = "0x4444444444444444444444444444444444444444";
const V_WBNB: &str = "0x5555555555555555555555555555555555555555";
const ISOLATED: &str = "0x6666666666666666666666666666666666666666";
const LP_POOL: &str = "0x7777777777777777777777777777777777777777";
fn addr(s: &str) -> Address {
    Address::from_str(s).unwrap()
}
fn encoded<T: SolCall>(v: T::Return) -> Vec<u8> {
    T::abi_encode_returns(&v)
}
fn amount(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}
fn units(n: u64) -> U256 {
    U256::from(n) * U256::from(10).pow(U256::from(18))
}

const BAD_CONTROLLER: usize = 1;
const BAD_DIRECTORY: usize = 2;
const ACCRUAL_ERROR: usize = 3;
const SNAPSHOT_ERROR: usize = 4;
const MISSING_DEBT_PRICE: usize = 5;
const BAD_FARM_USER: usize = 6;
const BAD_FACTORY: usize = 7;
const BAD_FARM_MANAGER: usize = 8;
const BAD_FARM_CUSTODY: usize = 9;
const BAD_NFT_LIMIT: usize = 10;
const MISSING_VAI_PRICE: usize = 11;
#[derive(Default)]
struct State {
    failure: AtomicUsize,
    venus: AtomicBool,
    pancake: AtomicBool,
    nested: AtomicUsize,
}
struct Fixture {
    server: MockServer,
    state: Arc<State>,
}
impl Fixture {
    async fn new() -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(State::default());
        Mock::given(method("GET")).and(path("/tokens")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"tokens":[
            {"chainId":56,"address":USD,"symbol":"USD"}, {"chainId":56,"address":WBNB,"symbol":"WBNB"},
            {"chainId":56,"address":V_USD,"symbol":"vUSD"}, {"chainId":56,"address":V_WBNB,"symbol":"vWBNB"},
            {"chainId":56,"address":deployments::VENUS_VBNB,"symbol":"vBNB"}, {"chainId":56,"address":deployments::VAI,"symbol":"VAI"}
        ]}))).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path_regex("^/prices/current/")).respond_with(move|r:&Request|{
            let mut coins=serde_json::Map::new();
            for key in r.url.path().trim_start_matches("/prices/current/").split(',') {
                if key==format!("bsc:{}", deployments::VAI) && observed.failure.load(Ordering::SeqCst)==MISSING_VAI_PRICE { continue; }
                if key==format!("bsc:{WBNB}") && observed.failure.load(Ordering::SeqCst)==MISSING_DEBT_PRICE{continue;}
                let price=if key=="coingecko:binancecoin" || key==format!("bsc:{WBNB}"){500}else if key==format!("bsc:{USD}") || key==format!("bsc:{}",deployments::VAI){1}else{panic!("Unexpected BSC quote {key}")};
                coins.insert(key.into(),json!({"price":price,"decimals":18,"confidence":0.99,"timestamp":Timestamp::now().as_second()}));
            }
            ResponseTemplate::new(200).set_body_json(json!({"coins":coins}))
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("POST"))
            .and(path("/rpc"))
            .respond_with(move |r: &Request| rpc(r, &observed))
            .mount(&server)
            .await;
        Self { server, state }
    }
    fn adapter(&self, venus: bool, pancake: bool) -> Bsc {
        self.adapter_with_filter(venus, pancake, TokenFilter::default())
    }
    fn adapter_with_filter(&self, venus: bool, pancake: bool, filter: TokenFilter) -> Bsc {
        self.state.venus.store(venus, Ordering::SeqCst);
        self.state.pancake.store(pancake, Ordering::SeqCst);
        let url = self.server.uri();
        let c: Config = toml::from_str(&format!(
            r#"[[wallets]]
label="BSC"
address="{WALLET}"
chains = ["bsc"]


[chains.bsc]
rpc_url="{url}/rpc"
multicall_batch_size=1
[chains.bsc.tokens]
registry_url="{url}/tokens"
[chains.bsc.prices]
api_url="{url}"
[chains.bsc.protocols]
aave=false
morpho=false
uniswap_v3=false
uniswap_v4=false
venus={venus}
pancakeswap_v3={pancake}
"#
        ))
        .unwrap();
        let ChainSettings::Bsc(chain) = c.chains["bsc"].clone() else {
            panic!()
        };
        Bsc::new(chain, filter).unwrap()
    }
}
fn rpc(r: &Request, state: &State) -> ResponseTemplate {
    let v: Value = r.body_json().unwrap();
    let result = match v["method"].as_str().unwrap() {
        "eth_chainId" => json!("0x38"),
        "eth_getBlockByNumber" => {
            let n = u64::from_str_radix(
                v["params"][0].as_str().unwrap().trim_start_matches("0x"),
                16,
            )
            .unwrap();
            json!({"number":format!("0x{n:x}"),"hash":format!("0x{n:064x}"),"timestamp":format!("0x{:x}",Timestamp::now().as_second())})
        }
        "eth_getLogs" => json!([]),
        "eth_call" => {
            assert_eq!(v["params"][0]["to"], MULTICALL);
            assert_eq!(v["params"][1]["requireCanonical"], true);
            let block = u64::from_str_radix(
                v["params"][1]["blockHash"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("0x"),
                16,
            )
            .unwrap();
            let batch = Multicall3::aggregate3Call::abi_decode_validate(
                &hex::decode(v["params"][0]["data"].as_str().unwrap()).unwrap(),
            )
            .unwrap();
            assert!(batch.calls.len() <= 3);
            let mut accrued = BTreeSet::new();
            let results = batch
                .calls
                .iter()
                .map(|c| read(c, state, block, &mut accrued))
                .collect::<Vec<_>>();
            json!(hex::encode_prefixed(encoded::<Multicall3::aggregate3Call>(
                results
            )))
        }
        other => panic!("Unexpected RPC {other}"),
    };
    ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result}))
}
fn read(c: &Call3, state: &State, block: u64, accrued: &mut BTreeSet<String>) -> CallResult {
    let target = format!("{:#x}", c.target);
    let selector = &c.callData[..4];
    let failure = state.failure.load(Ordering::SeqCst);
    let data = if target == MULTICALL {
        if selector == Multicall3::getChainIdCall::SELECTOR {
            encoded::<Multicall3::getChainIdCall>(U256::from(56))
        } else if selector == Multicall3::getBlockNumberCall::SELECTOR {
            encoded::<Multicall3::getBlockNumberCall>(U256::from(block))
        } else if selector == Multicall3::getEthBalanceCall::SELECTOR {
            encoded::<Multicall3::getEthBalanceCall>(units(1))
        } else {
            state.nested.fetch_add(1, Ordering::SeqCst);
            let nested = Multicall3::aggregate3Call::abi_decode_validate(&c.callData).unwrap();
            assert_eq!(nested.calls.len(), 2);
            let results = nested
                .calls
                .iter()
                .map(|c| read(c, state, block, accrued))
                .collect::<Vec<_>>();
            encoded::<Multicall3::aggregate3Call>(results)
        }
    } else if target == deployments::VENUS_POOL_REGISTRY {
        assert_eq!(selector, PoolRegistry::getAllPoolsCall::SELECTOR);
        let pool = || VenusPool {
            name: "Isolated".into(),
            creator: addr(WALLET),
            comptroller: addr(ISOLATED),
            blockPosted: U256::from(1),
            timestampPosted: U256::from(1),
        };
        encoded::<PoolRegistry::getAllPoolsCall>(if failure == BAD_DIRECTORY {
            vec![pool(), pool()]
        } else {
            vec![pool()]
        })
    } else if [deployments::VENUS_CORE, ISOLATED].contains(&target.as_str()) {
        if selector == Comptroller::isComptrollerCall::SELECTOR {
            encoded::<Comptroller::isComptrollerCall>(true)
        } else if selector == Comptroller::poolRegistryCall::SELECTOR {
            encoded::<Comptroller::poolRegistryCall>(addr(deployments::VENUS_POOL_REGISTRY))
        } else if selector == Comptroller::vaiControllerCall::SELECTOR {
            encoded::<Comptroller::vaiControllerCall>(addr(deployments::VENUS_VAI_CONTROLLER))
        } else if selector == Comptroller::mintedVAIsCall::SELECTOR {
            encoded::<Comptroller::mintedVAIsCall>(units(5))
        } else if selector == Comptroller::getAllMarketsCall::SELECTOR {
            encoded::<Comptroller::getAllMarketsCall>(if target == ISOLATED {
                vec![addr(V_WBNB)]
            } else {
                vec![addr(V_USD), addr(deployments::VENUS_VBNB)]
            })
        } else if selector == Comptroller::getAssetsInCall::SELECTOR {
            assert_eq!(
                Comptroller::getAssetsInCall::abi_decode_validate(&c.callData)
                    .unwrap()
                    .account,
                addr(WALLET)
            );
            encoded::<Comptroller::getAssetsInCall>(if target == ISOLATED {
                vec![addr(V_WBNB)]
            } else {
                vec![addr(V_USD), addr(deployments::VENUS_VBNB)]
            })
        } else {
            assert_eq!(selector, Comptroller::marketsCall::SELECTOR);
            encoded::<Comptroller::marketsCall>(Comptroller::marketsReturn {
                listed: true,
                collateralFactor: units(1) * U256::from(75) / U256::from(100),
                thirdWord: if target == ISOLATED {
                    units(1) * U256::from(80) / U256::from(100)
                } else {
                    U256::ONE
                },
            })
        }
    } else if target == deployments::VENUS_VAI_CONTROLLER {
        if selector == VaiController::comptrollerCall::SELECTOR {
            encoded::<VaiController::comptrollerCall>(addr(deployments::VENUS_CORE))
        } else if selector == VaiController::accrueVAIInterestCall::SELECTOR {
            accrued.insert(target.clone());
            encoded::<VaiController::accrueVAIInterestCall>(().into())
        } else {
            assert!(
                accrued.contains(&target),
                "VAI interest must accrue in the same eth_call"
            );
            encoded::<VaiController::getVAIRepayAmountCall>(units(9))
        }
    } else if [V_USD, V_WBNB, deployments::VENUS_VBNB].contains(&target.as_str())
        && selector == VToken::comptrollerCall::SELECTOR
    {
        encoded::<VToken::comptrollerCall>(if failure == BAD_CONTROLLER {
            Address::ZERO
        } else if target == V_WBNB {
            addr(ISOLATED)
        } else {
            addr(deployments::VENUS_CORE)
        })
    } else if selector == VToken::underlyingCall::SELECTOR {
        assert_ne!(
            target,
            deployments::VENUS_VBNB,
            "Native vBNB has no underlying() getter"
        );
        encoded::<VToken::underlyingCall>(addr(if target == V_USD { USD } else { WBNB }))
    } else if selector == VToken::accrueInterestCall::SELECTOR {
        accrued.insert(target.clone());
        encoded::<VToken::accrueInterestCall>(U256::from(if failure == ACCRUAL_ERROR {
            12
        } else {
            0
        }))
    } else if selector == VToken::getAccountSnapshotCall::SELECTOR {
        assert!(
            accrued.contains(&target),
            "Venus snapshot must follow simulated accrual in the same RPC chunk"
        );
        let (shares, debt, rate) = if target == V_USD {
            (
                U256::from(100 * 100_000_000_u64),
                units(6),
                U256::from(2) * U256::from(10).pow(U256::from(28)),
            )
        } else if target == deployments::VENUS_VBNB {
            (
                U256::from(50 * 100_000_000_u64),
                U256::ZERO,
                U256::from(2) * U256::from(10).pow(U256::from(26)),
            )
        } else {
            (
                U256::ZERO,
                units(2),
                U256::from(2) * U256::from(10).pow(U256::from(26)),
            )
        };
        encoded::<VToken::getAccountSnapshotCall>(VToken::getAccountSnapshotReturn {
            error: U256::from(usize::from(failure == SNAPSHOT_ERROR)),
            shares,
            debt,
            exchangeRate: rate,
        })
    } else if target == deployments::PANCAKE_V3_MANAGER {
        if selector == PositionManager::factoryCall::SELECTOR {
            encoded::<PositionManager::factoryCall>(if failure == BAD_FACTORY {
                Address::ZERO
            } else {
                addr(deployments::PANCAKE_V3_FACTORY)
            })
        } else if selector == PositionManager::balanceOfCall::SELECTOR {
            encoded::<PositionManager::balanceOfCall>(U256::from(if failure == BAD_NFT_LIMIT {
                1001
            } else {
                1
            }))
        } else if selector == PositionManager::tokenOfOwnerByIndexCall::SELECTOR {
            encoded::<PositionManager::tokenOfOwnerByIndexCall>(U256::from(7))
        } else if selector == PositionManager::ownerOfCall::SELECTOR {
            let id = PositionManager::ownerOfCall::abi_decode_validate(&c.callData)
                .unwrap()
                .tokenId;
            encoded::<PositionManager::ownerOfCall>(
                if id == U256::from(8) && failure != BAD_FARM_CUSTODY {
                    addr(deployments::PANCAKE_MASTER_CHEF)
                } else {
                    addr(WALLET)
                },
            )
        } else {
            encoded::<PositionManager::positionsCall>(PositionManager::positionsReturn {
                nonce: Default::default(),
                operator: Address::ZERO,
                token0: addr(USD),
                token1: addr(WBNB),
                fee: U24::from(2500),
                tickLower: I24::try_from(-60).unwrap(),
                tickUpper: I24::try_from(60).unwrap(),
                liquidity: 1_000_000_000_000_000_000,
                feeGrowthInside0LastX128: U256::from(1) << 128,
                feeGrowthInside1LastX128: U256::ZERO,
                tokensOwed0: 1_000_000_000_000_000_000,
                tokensOwed1: 2_000_000_000_000_000_000,
            })
        }
    } else if target == deployments::PANCAKE_MASTER_CHEF {
        if selector == MasterChefV3::nonfungiblePositionManagerCall::SELECTOR {
            encoded::<MasterChefV3::nonfungiblePositionManagerCall>(
                if failure == BAD_FARM_MANAGER {
                    Address::ZERO
                } else {
                    addr(deployments::PANCAKE_V3_MANAGER)
                },
            )
        } else if selector == PositionManager::balanceOfCall::SELECTOR {
            encoded::<PositionManager::balanceOfCall>(U256::from(1))
        } else if selector == PositionManager::tokenOfOwnerByIndexCall::SELECTOR {
            encoded::<PositionManager::tokenOfOwnerByIndexCall>(U256::from(8))
        } else {
            encoded::<MasterChefV3::userPositionInfosCall>(MasterChefV3::userPositionInfosReturn {
                liquidity: 1_000_000_000_000_000_000,
                boostLiquidity: 1_000_000_000_000_000_000,
                tickLower: I24::try_from(-60).unwrap(),
                tickUpper: I24::try_from(60).unwrap(),
                rewardGrowthInside: U256::ZERO,
                reward: U256::ZERO,
                user: if failure == BAD_FARM_USER {
                    Address::ZERO
                } else {
                    addr(WALLET)
                },
                pid: U256::ONE,
                boostMultiplier: U256::ONE,
            })
        }
    } else if target == deployments::PANCAKE_V3_FACTORY {
        encoded::<FactoryV3::getPoolCall>(addr(LP_POOL))
    } else if target == LP_POOL {
        if selector == PoolV3::slot0Call::SELECTOR {
            encoded::<PancakePoolV3::slot0Call>(PancakePoolV3::slot0Return {
                sqrtPriceX96: U160::from(1) << 96,
                tick: I24::ZERO,
                observationIndex: 0,
                observationCardinality: 1,
                observationCardinalityNext: 1,
                feeProtocol: 209718400,
                unlocked: true,
            })
        } else if selector == PoolV3::feeGrowthGlobal0X128Call::SELECTOR {
            encoded::<PoolV3::feeGrowthGlobal0X128Call>(U256::from(3) << 128)
        } else if selector == PoolV3::feeGrowthGlobal1X128Call::SELECTOR {
            encoded::<PoolV3::feeGrowthGlobal1X128Call>(U256::from(4) << 128)
        } else {
            encoded::<PoolV3::ticksCall>(PoolV3::ticksReturn {
                liquidityGross: 1_000_000_000_000_000_000,
                liquidityNet: 0,
                feeGrowthOutside0X128: U256::ZERO,
                feeGrowthOutside1X128: U256::ZERO,
                tickCumulativeOutside: Default::default(),
                secondsPerLiquidityOutsideX128: U160::ZERO,
                secondsOutside: 0,
                initialized: true,
            })
        }
    } else if selector == ERC20::balanceOfCall::SELECTOR {
        assert_eq!(
            ERC20::balanceOfCall::abi_decode_validate(&c.callData)
                .unwrap()
                .wallet,
            addr(WALLET)
        );
        let value = if target == USD {
            units(10)
        } else if state.venus.load(Ordering::SeqCst) && target == V_USD {
            U256::from(100 * 100_000_000_u64)
        } else if state.venus.load(Ordering::SeqCst) && target == deployments::VENUS_VBNB {
            U256::from(50 * 100_000_000_u64)
        } else {
            U256::ZERO
        };
        encoded::<ERC20::balanceOfCall>(value)
    } else if selector == ERC20::decimalsCall::SELECTOR {
        encoded::<ERC20::decimalsCall>(18)
    } else if selector == ERC20::symbolCall::SELECTOR {
        encoded::<ERC20::symbolCall>("ASSET".into())
    } else {
        panic!(
            "Unexpected contract {target} selector {}",
            hex::encode(selector)
        )
    };
    CallResult {
        success: true,
        returnData: data.into(),
    }
}

#[tokio::test]
async fn venus_tracks_core_isolated_native_bnb_and_accrued_vai_debt_without_duplicate_receipts() {
    let f = Fixture::new().await;
    let a = f.adapter(true, false);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("bsc", a.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let source = &p.sources[&format!("bsc/{WALLET}/Venus")];
    assert_eq!(source.positions.len(), 3);
    let core = source
        .positions
        .iter()
        .find(|p| p.id == deployments::VENUS_CORE)
        .unwrap();
    assert_eq!(core.assets_usd, Some(amount("700")));
    assert_eq!(core.debt_usd, Some(amount("6")));
    assert_eq!(core.net_usd, Some(amount("694")));
    let isolated = source.positions.iter().find(|p| p.id == ISOLATED).unwrap();
    assert_eq!(isolated.net_usd, Some(amount("-1000")));
    let vai = source
        .positions
        .iter()
        .find(|p| p.id == deployments::VENUS_VAI_CONTROLLER)
        .unwrap();
    assert_eq!(vai.debt_usd, Some(amount("9")));
    assert_eq!(p.total(), amount("195"));
    assert!(!p.incomplete());
    assert_eq!(
        p.sources[&format!("bsc/{WALLET}/Wallet")].positions.len(),
        2
    );
    assert_eq!(f.state.nested.load(Ordering::SeqCst), 4);
    assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
}
#[tokio::test]
async fn missing_venus_wrapped_debt_quote_remains_unknown_without_using_native_bnb_price() {
    let f = Fixture::new().await;
    f.state.failure.store(MISSING_DEBT_PRICE, Ordering::SeqCst);
    let a = f.adapter(true, false);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("bsc", a.read_sources(300).await));
    assert_eq!(p.unpriced(), 1);
    assert_eq!(p.total(), amount("1195"));
    let pos = p.sources[&format!("bsc/{WALLET}/Venus")]
        .positions
        .iter()
        .find(|p| p.id == ISOLATED)
        .unwrap();
    assert_eq!(pos.net_usd, None);
    assert!(
        pos.components
            .iter()
            .any(|c| c.kind == "debt" && c.amount == amount("2") && c.price_usd.is_none())
    );
}
#[tokio::test]
async fn venus_rejects_bad_directories_comptrollers_and_nonzero_error_codes() {
    for failure in [BAD_CONTROLLER, BAD_DIRECTORY, ACCRUAL_ERROR, SNAPSHOT_ERROR] {
        let f = Fixture::new().await;
        let a = f.adapter(true, false);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("bsc", a.read_sources(300).await),
            "{:?}",
            p.errors
        );
        let total = p.total();
        f.state.failure.store(failure, Ordering::SeqCst);
        assert!(!p.apply_batch("bsc", a.read_sources(301).await));
        assert_eq!(p.total(), total);
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    }
}
#[tokio::test]
async fn pancake_v3_reads_direct_and_masterchef_positions_with_uint32_protocol_fees() {
    let f = Fixture::new().await;
    let a = f.adapter(false, true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("bsc", a.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let source = &p.sources[&format!("bsc/{WALLET}/PancakeSwap v3")];
    assert_eq!(source.positions.len(), 2);
    for pos in &source.positions {
        assert!(pos.net_usd.unwrap() > amount("3003") && pos.net_usd.unwrap() < amount("3005"));
        assert_eq!(
            pos.components
                .iter()
                .filter(|c| c.kind == "principal" && c.amount > Decimal::ZERO)
                .count(),
            2
        );
        assert!(
            pos.components
                .iter()
                .any(|c| c.mint == USD && c.kind == "fees/owed" && c.amount == amount("3"))
        );
        assert!(
            pos.components
                .iter()
                .any(|c| c.mint == WBNB && c.kind == "fees/owed" && c.amount == amount("6"))
        );
    }
    let farm = source
        .positions
        .iter()
        .find(|p| p.id.ends_with("/8"))
        .unwrap();
    assert!(
        farm.accounts
            .contains(&deployments::PANCAKE_MASTER_CHEF.into())
    );
    assert!(farm.details.contains("beneficiary verified"));
    assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
}
#[tokio::test]
async fn pancake_factory_beneficiary_custody_and_limits_cannot_silently_drop_an_existing_position()
{
    for failure in [
        BAD_FACTORY,
        BAD_FARM_USER,
        BAD_FARM_MANAGER,
        BAD_FARM_CUSTODY,
        BAD_NFT_LIMIT,
    ] {
        let f = Fixture::new().await;
        let a = f.adapter(false, true);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("bsc", a.read_sources(300).await),
            "{:?}",
            p.errors
        );
        let total = p.total();
        f.state.failure.store(failure, Ordering::SeqCst);
        assert!(!p.apply_batch("bsc", a.read_sources(301).await));
        assert_eq!(p.total(), total);
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    }
}
#[tokio::test]
async fn bsc_lending_and_lp_readers_publish_together_at_one_block() {
    let f = Fixture::new().await;
    let a = f.adapter(true, true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("bsc", a.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    assert_eq!(p.sources.len(), 3);
    assert!(!p.incomplete());
    assert!(p.total() > amount("6200") && p.total() < amount("6205"));
}

#[tokio::test]
async fn venus_vai_liability_with_missing_price_is_never_treated_as_zero() {
    let f = Fixture::new().await;
    f.state.failure.store(MISSING_VAI_PRICE, Ordering::SeqCst);
    let a = f.adapter(true, false);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("bsc", a.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.unpriced(), 1);
    let vai = p.sources[&format!("bsc/{WALLET}/Venus")]
        .positions
        .iter()
        .find(|p| p.id == deployments::VENUS_VAI_CONTROLLER)
        .unwrap();
    assert_eq!(vai.net_usd, None);
    assert!(
        vai.components
            .iter()
            .any(|c| c.kind == "debt" && c.amount == amount("9"))
    );
}

#[tokio::test]
async fn wallet_filters_cannot_hide_venus_underlying_or_vai_liabilities() {
    let f = Fixture::new().await;
    let filter = TokenFilter {
        ignore: vec![WBNB.into(), deployments::VAI.into()],
        ..TokenFilter::default()
    };
    let a = f.adapter_with_filter(true, false, filter);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("bsc", a.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), amount("195"));
    assert!(
        p.sources[&format!("bsc/{WALLET}/Venus")]
            .positions
            .iter()
            .all(|p| !p.ignored && p.debt_usd.is_some())
    );
}
