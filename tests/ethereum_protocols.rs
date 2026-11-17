use alloy_primitives::{
    Address, U256,
    aliases::{I24, U24, U96, U112, U160},
    hex,
};
use alloy_sol_types::SolCall;
use crypto_portfolio_tui::{
    chains::ethereum::{
        Ethereum,
        abi::{CallResult, ERC20, MULTICALL, Multicall3, NATIVE_ETH},
        protocols::{
            aave::{self, DataProvider, LendingPool, ReserveToken},
            compound::{self, AssetInfo, Comet},
            uniswap::{self, FactoryV2, FactoryV3, PairV2, PoolV3, PositionManager},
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

const WALLET: &str = "0x00000000000000000000000000000000000000aa";
const A: &str = "0x1111111111111111111111111111111111111111";
const B: &str = "0x2222222222222222222222222222222222222222";
const ATOKEN: &str = "0xa1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
const PAIR: &str = "0x8888888888888888888888888888888888888888";
const POOL: &str = "0x7777777777777777777777777777777777777777";
fn addr(value: &str) -> Address {
    Address::from_str(value).unwrap()
}
fn encoded<T: SolCall>(value: T::Return) -> Vec<u8> {
    T::abi_encode_returns(&value)
}

#[derive(Default)]
struct State {
    missing_b: AtomicBool,
    wrong_decimals: AtomicBool,
    wrong_owner: AtomicBool,
    wrong_pair: AtomicBool,
    fail_debt_read: AtomicBool,
    no_nfts: AtomicBool,
    compound_borrow: AtomicBool,
    fail_compound_debt: AtomicBool,
    wrong_compound_base: AtomicBool,
    headers: AtomicUsize,
    aave_empty: AtomicBool,
    aave_unpledged: AtomicBool,
    sparse_ids: AtomicBool,
    no_atoken_inventory: AtomicBool,
    incoming_atoken: AtomicBool,
    large_reserves: AtomicBool,
    aave_v2: AtomicBool,
    corrupt_aave_bitmap: AtomicBool,
    omit_underlying_inventory: AtomicBool,
    unused_token_reads: AtomicUsize,
    compound_empty: AtomicBool,
    compound_high_slot: AtomicBool,
    aave_balance_reads: AtomicUsize,
    compound_asset_reads: AtomicUsize,
    metadata: AtomicUsize,
    price_requests: Mutex<BTreeSet<String>>,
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
                {"chainId":1,"address":A,"symbol":"AAA","decimals":18},
                {"chainId":1,"address":B,"symbol":"BBB","decimals":18},
                {"chainId":1,"address":ATOKEN,"symbol":"aAAA","decimals":0},
                {"chainId":1,"address":PAIR,"symbol":"UNI-V2","decimals":0},
                {"chainId":1,"address":uniswap::V3_MANAGER,"symbol":"UNI-V3-POS","decimals":0}
            ]})))
            .expect(1)
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path_regex("^/prices/current/")).respond_with(move|r:&Request|{
            let ids:BTreeSet<String>=r.url.path().trim_start_matches("/prices/current/").split(',').map(str::to_owned).collect();
            *observed.price_requests.lock().unwrap()=ids;
            let mut coins=serde_json::Map::new();
            coins.insert("coingecko:ethereum".into(),json!({"price":2000,"confidence":0.99,"timestamp":Timestamp::now().as_second()}));
            coins.insert(format!("ethereum:{A}"),json!({"price":2,"decimals":0,"confidence":0.99,"timestamp":Timestamp::now().as_second()}));
            coins.insert(format!("ethereum:{}",compound::MARKETS[0].base),json!({"price":1,"decimals":0,"confidence":0.99,"timestamp":Timestamp::now().as_second()}));
            if !observed.missing_b.load(Ordering::SeqCst){
                coins.insert(format!("ethereum:{B}"),json!({"price":1,"decimals":if observed.wrong_decimals.load(Ordering::SeqCst){18}else{0},"confidence":0.99,"timestamp":Timestamp::now().as_second()}));
            }
            ResponseTemplate::new(200).set_body_json(json!({"coins":coins}))
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("POST")).respond_with(move|r:&Request|{
            let request:Value=r.body_json().unwrap();
            let p=&request["params"];
            let value=match request["method"].as_str().unwrap(){
                "eth_chainId"=>json!("0x1"),
                "eth_blockNumber"=>json!("0x12c"),
                "eth_getLogs"=>{
                    if observed.incoming_atoken.load(Ordering::SeqCst) {
                        let n=u64::from_str_radix(p[0]["toBlock"].as_str().unwrap().trim_start_matches("0x"),16).unwrap();
                        json!([{"address":ATOKEN,"blockNumber":format!("0x{n:x}"),"blockHash":format!("0x{n:064x}"),"topics":[format!("{:#x}",alloy_primitives::keccak256("Transfer(address,address,uint256)")),format!("{:#x}",Address::ZERO.into_word()),format!("{:#x}",addr(WALLET).into_word())]}])
                    }else{json!([])}
                },
                "eth_getBlockByNumber"=>{
                    observed.headers.fetch_add(1,Ordering::SeqCst);
                    let n=u64::from_str_radix(p[0].as_str().unwrap().trim_start_matches("0x"),16).unwrap();
                    json!({"number":format!("0x{n:x}"),"hash":format!("0x{n:064x}"),"timestamp":format!("0x{:x}",Timestamp::now().as_second())})
                },
                "eth_call"=>{
                    assert_eq!(p[0]["to"],MULTICALL);
                    assert_eq!(p[1]["requireCanonical"],true);
                    let block=u64::from_str_radix(p[1]["blockHash"].as_str().unwrap().trim_start_matches("0x"),16).unwrap();
                    let batch=Multicall3::aggregate3Call::abi_decode_validate(&hex::decode(p[0]["data"].as_str().unwrap()).unwrap()).unwrap();
                    assert!(batch.calls.len()<=9);
                    let mut results=Vec::new();
                    for call in batch.calls {
                        let target=format!("{:#x}",call.target);
                        let selector=&call.callData[..4];
                        let mut success=true;
                        let data=if target==MULTICALL && selector==Multicall3::getChainIdCall::SELECTOR {
                            encoded::<Multicall3::getChainIdCall>(U256::from(1))
                        } else if target==MULTICALL && selector==Multicall3::getBlockNumberCall::SELECTOR {
                            encoded::<Multicall3::getBlockNumberCall>(U256::from(block))
                        } else if target==MULTICALL && selector==Multicall3::getEthBalanceCall::SELECTOR {
                            encoded::<Multicall3::getEthBalanceCall>(U256::from(2_000_000_000_000_000_000_u64))
                        } else if target==compound::MARKETS[0].comet {
                            compound_result(selector,&call.callData,&observed,&mut success)
                        } else if target==aave::MARKETS[if observed.aave_v2.load(Ordering::SeqCst){3}else{0}].provider {
                            aave_result(selector,&call.callData,&observed,&mut success)
                        } else if target==aave::MARKETS[if observed.aave_v2.load(Ordering::SeqCst){3}else{0}].pool {
                            aave_pool_result(selector,&call.callData,&observed)
                        } else if target==uniswap::V3_MANAGER {nft_result(selector,&observed)}
                        else if target==uniswap::V3_FACTORY {encoded::<FactoryV3::getPoolCall>(addr(POOL))}
                        else if target==POOL {pool_result(selector)}
                        else if target==uniswap::V2_FACTORY {
                            if selector==FactoryV2::feeToCall::SELECTOR {encoded::<FactoryV2::feeToCall>(Address::repeat_byte(3))}
                            else{encoded::<FactoryV2::getPairCall>(if observed.wrong_pair.load(Ordering::SeqCst){Address::repeat_byte(4)}else{addr(PAIR)})}
                        }
                        else if target==PAIR && selector==PairV2::factoryCall::SELECTOR {encoded::<PairV2::factoryCall>(addr(uniswap::V2_FACTORY))}
                        else if target==PAIR && selector==PairV2::token0Call::SELECTOR {encoded::<PairV2::token0Call>(addr(A))}
                        else if target==PAIR && selector==PairV2::token1Call::SELECTOR {encoded::<PairV2::token1Call>(addr(B))}
                        else if target==PAIR && selector==PairV2::totalSupplyCall::SELECTOR {encoded::<PairV2::totalSupplyCall>(U256::from(1000))}
                        else if target==PAIR && selector==PairV2::kLastCall::SELECTOR {encoded::<PairV2::kLastCall>(U256::from(81000000))}
                        else if target==PAIR && selector==PairV2::getReservesCall::SELECTOR {
                            encoded::<PairV2::getReservesCall>(PairV2::getReservesReturn {reserve0:U112::from(10000),reserve1:U112::from(10000),blockTimestampLast:0})
                        } else if selector==ERC20::balanceOfCall::SELECTOR {
                            if target.starts_with("0x0000000000000000000000000000000000000") {observed.unused_token_reads.fetch_add(1,Ordering::SeqCst);}
                            let wallet=ERC20::balanceOfCall::abi_decode_validate(&call.callData).unwrap().wallet;
                            let raw=match(target.as_str(),wallet==addr(PAIR)){
                                (A,true)=>10100,(B,true)=>10200,(A,false)=>100,(B,false)=>50,(ATOKEN,false)=>if observed.aave_empty.load(Ordering::SeqCst){0}else{500},(PAIR,false)=>100,_=>0
                            };
                            encoded::<ERC20::balanceOfCall>(U256::from(raw))
                        } else if selector==ERC20::decimalsCall::SELECTOR {
                            observed.metadata.fetch_add(1,Ordering::SeqCst);
                            encoded::<ERC20::decimalsCall>(0)
                        } else if selector==ERC20::symbolCall::SELECTOR {encoded::<ERC20::symbolCall>("TOKEN".into())}
                        else{panic!("Unexpected protocol call to {target}")};
                        results.push(CallResult {success,returnData:data.into()});
                    }
                    json!(hex::encode_prefixed(Multicall3::aggregate3Call::abi_encode_returns(&results)))
                },
                _=>panic!("Unexpected RPC method"),
            };
            ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,"result":value}))
        }).mount(&server).await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path("/inventory")).respond_with(move|_:&Request| {
            let mut tokens=vec![A,PAIR];
            if !observed.omit_underlying_inventory.load(Ordering::SeqCst) {tokens.push(B);}
            if !observed.no_atoken_inventory.load(Ordering::SeqCst) && !observed.aave_empty.load(Ordering::SeqCst) {tokens.push(ATOKEN);}
            ResponseTemplate::new(200).set_body_json(json!({"status":"1","message":"OK","result":tokens.into_iter().map(|address|json!({"TokenAddress":address})).collect::<Vec<_>>()}))
        }).mount(&server).await;
        Self { server, state }
    }
    fn config(&self) -> Config {
        let url = self.server.uri();
        toml::from_str(&format!(
            r#"[[wallets]]
label="Protocols"
address="{WALLET}"
chains = ["ethereum"]


[chains.ethereum]
rpc_url="{url}"
multicall_batch_size=7
[chains.ethereum.tokens]
registry_url="{url}/tokens"
[chains.ethereum.prices]
api_url="{url}"
[chains.ethereum.protocols]
aave=true
aave_markets=["{aave_market}"]
uniswap_v3=true
uniswap_v4=false
routescan_api_url="{url}/inventory"
morpho=false
spark=false
maple=false
fluid=false
pendle=false
curve=false
convex=false
compound_v3=false
uniswap_v2_pairs=["{PAIR}"]
"#,
            aave_market = if self.state.aave_v2.load(Ordering::SeqCst) {
                "v2-core"
            } else {
                "v3-core"
            }
        ))
        .unwrap()
    }
    fn adapter(&self, config: &Config) -> Ethereum {
        let ChainSettings::Ethereum(chain) = &config.chains["ethereum"] else {
            unreachable!()
        };
        Ethereum::new(chain.clone(), config.tokens.clone()).unwrap()
    }
    fn compound_config(&self) -> Config {
        let mut config = self.config();
        let ChainSettings::Ethereum(chain) = config.chains.get_mut("ethereum").unwrap() else {
            unreachable!()
        };
        chain.protocols.compound_v3 = true;
        chain.protocols.compound_markets = vec!["usdc".into()];
        // It must still be removed from raw holdings when explicitly requested.
        chain.tokens.extra.push(compound::MARKETS[0].comet.into());
        config
    }
}

fn compound_result(selector: &[u8], data: &[u8], state: &State, success: &mut bool) -> Vec<u8> {
    let borrowing = state.compound_borrow.load(Ordering::SeqCst);
    if selector == Comet::baseTokenCall::SELECTOR {
        encoded::<Comet::baseTokenCall>(if state.wrong_compound_base.load(Ordering::SeqCst) {
            addr(B)
        } else {
            addr(compound::MARKETS[0].base)
        })
    } else if selector == Comet::userBasicCall::SELECTOR {
        encoded::<Comet::userBasicCall>(Comet::userBasicReturn {
            principal: if state.compound_empty.load(Ordering::SeqCst) {
                Default::default()
            } else if borrowing {
                (-200_i64).try_into().unwrap()
            } else {
                800_i64.try_into().unwrap()
            },
            baseTrackingIndex: 0,
            baseTrackingAccrued: 0,
            assetsIn: if state.compound_empty.load(Ordering::SeqCst)
                || state.compound_high_slot.load(Ordering::SeqCst)
            {
                0
            } else {
                1
            },
            reserved: if state.compound_high_slot.load(Ordering::SeqCst) {
                2
            } else {
                0
            },
        })
    } else if selector == Comet::numAssetsCall::SELECTOR {
        encoded::<Comet::numAssetsCall>(if state.compound_high_slot.load(Ordering::SeqCst) {
            24
        } else {
            1
        })
    } else if selector == Comet::getAssetInfoCall::SELECTOR {
        state.compound_asset_reads.fetch_add(1, Ordering::SeqCst);
        let index = Comet::getAssetInfoCall::abi_decode_validate(data)
            .unwrap()
            .index;
        assert_eq!(
            index,
            if state.compound_high_slot.load(Ordering::SeqCst) {
                17
            } else {
                0
            }
        );
        encoded::<Comet::getAssetInfoCall>(AssetInfo {
            offset: index,
            asset: addr(A),
            priceFeed: Address::repeat_byte(9),
            scale: 1,
            borrowCollateralFactor: 750_000_000_000_000_000,
            liquidateCollateralFactor: 800_000_000_000_000_000,
            liquidationFactor: 900_000_000_000_000_000,
            supplyCap: 1_000_000,
        })
    } else if selector == Comet::balanceOfCall::SELECTOR {
        encoded::<Comet::balanceOfCall>(U256::from(if borrowing { 0 } else { 800 }))
    } else if selector == Comet::borrowBalanceOfCall::SELECTOR {
        *success = !state.fail_compound_debt.load(Ordering::SeqCst);
        encoded::<Comet::borrowBalanceOfCall>(U256::from(if borrowing { 200 } else { 0 }))
    } else {
        assert_eq!(selector, Comet::collateralBalanceOfCall::SELECTOR);
        encoded::<Comet::collateralBalanceOfCall>(500)
    }
}

fn aave_result(selector: &[u8], data: &[u8], state: &State, success: &mut bool) -> Vec<u8> {
    if selector == DataProvider::ADDRESSES_PROVIDERCall::SELECTOR {
        encoded::<DataProvider::ADDRESSES_PROVIDERCall>(addr(
            aave::MARKETS[if state.aave_v2.load(Ordering::SeqCst) {
                3
            } else {
                0
            }]
            .addresses_provider,
        ))
    } else if selector == DataProvider::getAllATokensCall::SELECTOR {
        encoded::<DataProvider::getAllATokensCall>(aave_catalog(true, state))
    } else if selector == DataProvider::getAllReservesTokensCall::SELECTOR {
        encoded::<DataProvider::getAllReservesTokensCall>(aave_catalog(false, state))
    } else if selector == DataProvider::getReserveTokensAddressesCall::SELECTOR {
        let asset = DataProvider::getReserveTokensAddressesCall::abi_decode_validate(data)
            .unwrap()
            .asset;
        encoded::<DataProvider::getReserveTokensAddressesCall>(
            DataProvider::getReserveTokensAddressesReturn {
                aTokenAddress: if asset == addr(A) {
                    addr(ATOKEN)
                } else {
                    Address::repeat_byte(0xa2)
                },
                stableDebtTokenAddress: Address::repeat_byte(0xd1),
                variableDebtTokenAddress: Address::repeat_byte(0xd2),
            },
        )
    } else {
        assert_eq!(selector, DataProvider::getUserReserveDataCall::SELECTOR);
        state.aave_balance_reads.fetch_add(1, Ordering::SeqCst);
        let asset = DataProvider::getUserReserveDataCall::abi_decode_validate(data)
            .unwrap()
            .asset;
        if asset == addr(B) && state.fail_debt_read.load(Ordering::SeqCst) {
            *success = false;
        }
        encoded::<DataProvider::getUserReserveDataCall>(DataProvider::getUserReserveDataReturn {
            currentATokenBalance: U256::from(if state.aave_empty.load(Ordering::SeqCst) {
                0
            } else if asset == addr(A) {
                500
            } else {
                20
            }),
            currentStableDebt: U256::from(
                if asset == addr(B)
                    && !state.aave_unpledged.load(Ordering::SeqCst)
                    && !state.aave_empty.load(Ordering::SeqCst)
                {
                    50
                } else {
                    0
                },
            ),
            currentVariableDebt: U256::from(
                if asset == addr(B)
                    && !state.aave_unpledged.load(Ordering::SeqCst)
                    && !state.aave_empty.load(Ordering::SeqCst)
                {
                    150
                } else {
                    0
                },
            ),
            principalStableDebt: U256::ZERO,
            scaledVariableDebt: U256::ZERO,
            stableBorrowRate: U256::ZERO,
            liquidityRate: U256::ZERO,
            stableRateLastUpdated: Default::default(),
            usageAsCollateralEnabled: asset == addr(A)
                && !state.aave_unpledged.load(Ordering::SeqCst),
        })
    }
}
fn aave_catalog(receipts: bool, state: &State) -> Vec<ReserveToken> {
    let mut rows = vec![
        ReserveToken {
            symbol: "AAA".into(),
            tokenAddress: if receipts { addr(ATOKEN) } else { addr(A) },
        },
        ReserveToken {
            symbol: "BBB".into(),
            tokenAddress: if receipts {
                Address::repeat_byte(0xa2)
            } else {
                addr(B)
            },
        },
    ];
    if state.large_reserves.load(Ordering::SeqCst) {
        rows.extend((0..80).map(|index| ReserveToken {
            symbol: "UNUSED".into(),
            tokenAddress: Address::from_word(
                U256::from(1000 + index + if receipts { 1000 } else { 0 }).into(),
            ),
        }));
    }
    rows
}
fn aave_pool_result(selector: &[u8], data: &[u8], state: &State) -> Vec<u8> {
    let empty =
        state.aave_empty.load(Ordering::SeqCst) || state.aave_unpledged.load(Ordering::SeqCst);
    if selector == LendingPool::getUserConfigurationCall::SELECTOR {
        return encoded::<LendingPool::getUserConfigurationCall>(
            if empty || state.corrupt_aave_bitmap.load(Ordering::SeqCst) {
                U256::ZERO
            } else if state.sparse_ids.load(Ordering::SeqCst) {
                (U256::from(1) << 19) | (U256::from(1) << 24)
            } else {
                U256::from(6)
            },
        );
    }
    if selector == LendingPool::getReserveAddressByIdCall::SELECTOR {
        let id = LendingPool::getReserveAddressByIdCall::abi_decode_validate(data)
            .unwrap()
            .id;
        return encoded::<LendingPool::getReserveAddressByIdCall>(addr(
            if state.sparse_ids.load(Ordering::SeqCst) {
                match id {
                    9 => A,
                    12 => B,
                    _ => panic!("Sparse ID used as compact reserve index"),
                }
            } else {
                match id {
                    0 => A,
                    1 => B,
                    _ => panic!("Unknown reserve ID"),
                }
            },
        ));
    }
    assert_eq!(selector, LendingPool::getUserAccountDataCall::SELECTOR);
    encoded::<LendingPool::getUserAccountDataCall>(LendingPool::getUserAccountDataReturn {
        totalCollateralBase: U256::from(if empty { 0 } else { 1000 }),
        totalDebtBase: U256::from(if empty { 0 } else { 200 }),
        availableBorrowsBase: U256::from(550),
        currentLiquidationThreshold: U256::from(8000),
        ltv: U256::from(7500),
        healthFactor: U256::from(1_500_000_000_000_000_000_u64),
    })
}

fn nft_result(selector: &[u8], state: &State) -> Vec<u8> {
    if selector == PositionManager::factoryCall::SELECTOR {
        encoded::<PositionManager::factoryCall>(addr(uniswap::V3_FACTORY))
    } else if selector == PositionManager::balanceOfCall::SELECTOR {
        encoded::<PositionManager::balanceOfCall>(U256::from(u8::from(
            !state.no_nfts.load(Ordering::SeqCst),
        )))
    } else if selector == PositionManager::tokenOfOwnerByIndexCall::SELECTOR {
        encoded::<PositionManager::tokenOfOwnerByIndexCall>(U256::from(7))
    } else if selector == PositionManager::ownerOfCall::SELECTOR {
        encoded::<PositionManager::ownerOfCall>(if state.wrong_owner.load(Ordering::SeqCst) {
            Address::repeat_byte(5)
        } else {
            addr(WALLET)
        })
    } else {
        encoded::<PositionManager::positionsCall>(PositionManager::positionsReturn {
            nonce: U96::ZERO,
            operator: Address::ZERO,
            token0: addr(A),
            token1: addr(B),
            fee: U24::from(3000),
            tickLower: I24::try_from(-60).unwrap(),
            tickUpper: I24::try_from(60).unwrap(),
            liquidity: 1_000_000,
            feeGrowthInside0LastX128: U256::from(1) << 128,
            feeGrowthInside1LastX128: U256::ZERO,
            tokensOwed0: 7,
            tokensOwed1: 11,
        })
    }
}
fn pool_result(selector: &[u8]) -> Vec<u8> {
    if selector == PoolV3::slot0Call::SELECTOR {
        encoded::<PoolV3::slot0Call>(PoolV3::slot0Return {
            sqrtPriceX96: U160::from(1) << 96,
            tick: I24::ZERO,
            observationIndex: 0,
            observationCardinality: 1,
            observationCardinalityNext: 1,
            feeProtocol: 0,
            unlocked: true,
        })
    } else if selector == PoolV3::feeGrowthGlobal0X128Call::SELECTOR {
        encoded::<PoolV3::feeGrowthGlobal0X128Call>(U256::from(2) << 128)
    } else if selector == PoolV3::feeGrowthGlobal1X128Call::SELECTOR {
        encoded::<PoolV3::feeGrowthGlobal1X128Call>(U256::ZERO)
    } else {
        encoded::<PoolV3::ticksCall>(PoolV3::ticksReturn {
            liquidityGross: 1_000_000,
            liquidityNet: 0,
            feeGrowthOutside0X128: U256::ZERO,
            feeGrowthOutside1X128: U256::ZERO,
            tickCumulativeOutside: Default::default(),
            secondsPerLiquidityOutsideX128: U160::ZERO,
            secondsOutside: 0,
            initialized: true,
        })
    }
}

#[tokio::test]
async fn lp_principal_accrued_fees_and_aave_interest_debt_share_one_snapshot_without_receipt_double_counting()
 {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter(&fixture.config());
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), Decimal::from(2_017_071));
    assert!(!p.incomplete());
    assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    let wallet = &p.sources[&format!("ethereum/{WALLET}/Wallet")];
    assert!(
        wallet
            .positions
            .iter()
            .all(|p| !matches!(p.mint.as_deref(), Some(ATOKEN | PAIR)))
    );
    assert_eq!(
        wallet
            .positions
            .iter()
            .filter_map(|p| p.net_usd)
            .sum::<Decimal>(),
        Decimal::from(4250)
    );
    let aave = &p.sources[&format!("ethereum/{WALLET}/Aave")].positions[0];
    assert_eq!(aave.assets_usd, Some(Decimal::from(1020)));
    assert_eq!(aave.debt_usd, Some(Decimal::from(200)));
    assert_eq!(aave.net_usd, Some(Decimal::from(820)));
    assert_eq!(aave.ltv, Some(Decimal::new(2, 1)));
    assert_eq!(aave.liquidation_ltv, Some(Decimal::new(8, 1)));
    assert_eq!(
        p.sources[&format!("ethereum/{WALLET}/Uniswap v3")].positions[0].net_usd,
        Some(Decimal::from(2_009_010))
    );
    assert_eq!(
        p.sources[&format!("ethereum/{WALLET}/Uniswap v2")].positions[0].net_usd,
        Some(Decimal::from(2991))
    );
    assert_eq!(fixture.state.metadata.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.state.price_requests.lock().unwrap().len(), 3);
    p.sample();
    assert_eq!(p.history.len(), 1);
    assert_eq!(
        p.history[0].wallets[&format!("ethereum/{WALLET}")]
            .assets
            .values()
            .copied()
            .sum::<Decimal>(),
        p.total()
    );
}

#[tokio::test]
async fn missing_or_mismatched_liability_quotes_leave_the_whole_account_unpriced() {
    for bad_decimals in [false, true] {
        let fixture = Fixture::new().await;
        fixture
            .state
            .missing_b
            .store(!bad_decimals, Ordering::SeqCst);
        fixture
            .state
            .wrong_decimals
            .store(bad_decimals, Ordering::SeqCst);
        let adapter = fixture.adapter(&fixture.config());
        let mut p = Portfolio::default();
        assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
        let aave = &p.sources[&format!("ethereum/{WALLET}/Aave")].positions[0];
        assert_eq!(aave.net_usd, None);
        assert_eq!(aave.debt_usd, None);
        assert!(aave.valuation_error.is_some());
        let debt = aave.components.iter().find(|c| c.kind == "debt").unwrap();
        assert_eq!(debt.amount, Decimal::from(200));
        assert!(debt.value_usd.is_none());
        assert_eq!(p.total(), Decimal::from(4200));
        assert!(p.incomplete());
    }
}

#[tokio::test]
async fn wallet_filters_cannot_hide_aave_collateral_or_liabilities() {
    let fixture = Fixture::new().await;
    let mut config = fixture.config();
    config.tokens.ignore = vec![B.into(), ATOKEN.into()];
    let adapter = fixture.adapter(&config);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    assert_eq!(p.total(), Decimal::from(2_017_021));
    assert_eq!(
        p.sources[&format!("ethereum/{WALLET}/Aave")].positions[0].debt_usd,
        Some(Decimal::from(200))
    );
    assert!(
        fixture
            .state
            .price_requests
            .lock()
            .unwrap()
            .contains(&format!("ethereum:{B}"))
    );
    assert!(
        !fixture
            .state
            .price_requests
            .lock()
            .unwrap()
            .contains(&format!("ethereum:{ATOKEN}"))
    );
}

#[tokio::test]
async fn bad_ownership_noncanonical_pairs_and_failed_debt_reads_reject_the_entire_refresh() {
    for fault in 0..3 {
        let fixture = Fixture::new().await;
        let adapter = fixture.adapter(&fixture.config());
        let mut p = Portfolio::default();
        assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
        let total = p.total();
        match fault {
            0 => fixture.state.wrong_owner.store(true, Ordering::SeqCst),
            1 => fixture.state.wrong_pair.store(true, Ordering::SeqCst),
            _ => fixture.state.fail_debt_read.store(true, Ordering::SeqCst),
        }
        assert!(!p.apply_batch("ethereum", adapter.read_sources(301).await));
        assert_eq!(p.total(), total);
        assert_eq!(p.chains["ethereum"].snapshot_cursor, Some(300));
    }
}

#[tokio::test]
async fn closed_nft_positions_disappear_at_the_next_complete_snapshot() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter(&fixture.config());
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    fixture.state.no_nfts.store(true, Ordering::SeqCst);
    assert!(p.apply_batch("ethereum", adapter.read_sources(301).await));
    assert!(
        !p.sources
            .contains_key(&format!("ethereum/{WALLET}/Uniswap v3"))
    );
    assert_eq!(p.total(), Decimal::from(8061));
    assert_eq!(
        p.sources[&format!("ethereum/{WALLET}/Wallet")]
            .positions
            .iter()
            .find(|p| p.mint.as_deref() == Some(NATIVE_ETH))
            .unwrap()
            .amount,
        Some(Decimal::from(2))
    );
}

#[tokio::test]
async fn compound_tracks_accrued_base_supply_or_debt_and_collateral_without_duplicate_receipts() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter(&fixture.compound_config());
    let mut portfolio = Portfolio::default();
    for (block, borrowing, net) in [(300, false, 1800), (301, true, 800)] {
        fixture
            .state
            .compound_borrow
            .store(borrowing, Ordering::SeqCst);
        assert!(
            portfolio.apply_batch("ethereum", adapter.read_sources(block).await),
            "{:?}",
            portfolio.errors
        );
        let position = &portfolio.sources[&format!("ethereum/{WALLET}/Compound v3")].positions[0];
        assert_eq!(position.net_usd, Some(Decimal::from(net)));
        assert_eq!(
            position.debt_usd,
            Some(Decimal::from(if borrowing { 200 } else { 0 }))
        );
        assert_eq!(
            position.ltv,
            borrowing
                .then_some(Decimal::new(2, 1))
                .or(Some(Decimal::ZERO))
        );
        assert_eq!(portfolio.total(), Decimal::from(2_017_071 + net));
        assert!(
            portfolio
                .sources
                .values()
                .all(|source| source.state_cursor == Some(block))
        );
        assert!(
            portfolio.sources[&format!("ethereum/{WALLET}/Wallet")]
                .positions
                .iter()
                .all(|p| p.mint.as_deref() != Some(compound::MARKETS[0].comet))
        );
    }
}

#[tokio::test]
async fn compound_failures_preserve_the_previous_complete_snapshot() {
    for bad_base in [false, true] {
        let fixture = Fixture::new().await;
        let adapter = fixture.adapter(&fixture.compound_config());
        let mut portfolio = Portfolio::default();
        assert!(portfolio.apply_batch("ethereum", adapter.read_sources(300).await));
        let total = portfolio.total();
        fixture
            .state
            .wrong_compound_base
            .store(bad_base, Ordering::SeqCst);
        fixture
            .state
            .fail_compound_debt
            .store(!bad_base, Ordering::SeqCst);
        assert!(!portfolio.apply_batch("ethereum", adapter.read_sources(301).await));
        assert_eq!(portfolio.total(), total);
        assert_eq!(portfolio.chains["ethereum"].snapshot_cursor, Some(300));
    }
}

#[tokio::test]
async fn aave_queries_only_selected_reserves_even_with_a_large_directory_and_no_receipt_hint() {
    let fixture = Fixture::new().await;
    fixture.state.large_reserves.store(true, Ordering::SeqCst);
    fixture
        .state
        .no_atoken_inventory
        .store(true, Ordering::SeqCst);
    fixture.state.sparse_ids.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(&fixture.config());
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(fixture.state.aave_balance_reads.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.state.unused_token_reads.load(Ordering::SeqCst), 0);
    let position = &p.sources[&format!("ethereum/{WALLET}/Aave")].positions[0];
    assert_eq!(position.debt_usd, Some(Decimal::from(200)));
}
#[tokio::test]
async fn empty_aave_accounts_skip_all_reserve_balances() {
    let fixture = Fixture::new().await;
    fixture.state.aave_empty.store(true, Ordering::SeqCst);
    fixture.state.large_reserves.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(&fixture.config());
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(fixture.state.aave_balance_reads.load(Ordering::SeqCst), 0);
    assert!(!p.sources.contains_key(&format!("ethereum/{WALLET}/Aave")));
}
#[tokio::test]
async fn new_unpledged_aave_receipts_are_found_from_transfers_without_a_bitmap_bit() {
    let fixture = Fixture::new().await;
    fixture.state.aave_unpledged.store(true, Ordering::SeqCst);
    fixture
        .state
        .no_atoken_inventory
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(&fixture.config());
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    assert!(!p.sources.contains_key(&format!("ethereum/{WALLET}/Aave")));
    fixture.state.incoming_atoken.store(true, Ordering::SeqCst);
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    let position = &p.sources[&format!("ethereum/{WALLET}/Aave")].positions[0];
    assert!(
        position
            .components
            .iter()
            .any(|c| c.kind == "deposit" && c.amount == Decimal::from(500))
    );
    assert_eq!(position.debt_usd, Some(Decimal::ZERO));
}
#[tokio::test]
async fn aave_v2_uses_its_dense_reserve_ids_and_keeps_stable_debt() {
    let fixture = Fixture::new().await;
    fixture.state.aave_v2.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(&fixture.config());
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(
        p.sources[&format!("ethereum/{WALLET}/Aave")].positions[0].debt_usd,
        Some(Decimal::from(200))
    );
}
#[tokio::test]
async fn compound_skips_empty_accounts_and_supports_extended_collateral_flags() {
    for empty in [true, false] {
        let fixture = Fixture::new().await;
        fixture.state.compound_empty.store(empty, Ordering::SeqCst);
        fixture
            .state
            .compound_high_slot
            .store(!empty, Ordering::SeqCst);
        let adapter = fixture.adapter(&fixture.compound_config());
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("ethereum", adapter.read_sources(300).await),
            "{:?}",
            p.errors
        );
        assert_eq!(
            fixture.state.compound_asset_reads.load(Ordering::SeqCst),
            usize::from(!empty)
        );
        let position = p.sources.get(&format!("ethereum/{WALLET}/Compound v3"));
        if empty {
            assert!(position.is_none());
        } else {
            assert!(
                position.unwrap().positions[0]
                    .components
                    .iter()
                    .any(|c| c.kind == "collateral" && c.amount == Decimal::from(500))
            );
        }
    }
}

#[tokio::test]
async fn protocol_token_dependencies_reconcile_an_asset_missing_from_wallet_inventory() {
    let fixture = Fixture::new().await;
    fixture
        .state
        .omit_underlying_inventory
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(&fixture.config());
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("ethereum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let holding = p.sources[&format!("ethereum/{WALLET}/Wallet")]
        .positions
        .iter()
        .find(|p| p.id == B)
        .unwrap();
    assert_eq!(holding.amount, Some(Decimal::from(50)));
}

#[tokio::test]
async fn an_inconsistent_aave_bitmap_cannot_silently_remove_existing_debt() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter(&fixture.config());
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", adapter.read_sources(300).await));
    let total = p.total();
    fixture
        .state
        .corrupt_aave_bitmap
        .store(true, Ordering::SeqCst);
    assert!(!p.apply_batch("ethereum", adapter.read_sources(301).await));
    assert_eq!(p.total(), total);
    assert_eq!(p.chains["ethereum"].snapshot_cursor, Some(300));
}
