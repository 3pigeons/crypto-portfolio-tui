use alloy_primitives::{Address, U256, hex};
use alloy_sol_types::SolCall;
use crypto_portfolio_tui::{
    chains::{
        evm::{
            abi::{Call3, CallResult, ERC20, MULTICALL, Multicall3},
            protocols::{
                aave::{DataProvider, LendingPool, ReserveToken},
                curvance::{AccountSnapshot, CToken, CentralRegistry, MarketManager},
                neverland::{StaticNToken, StaticNTokenFactory},
                vaults::Vault,
            },
        },
        monad::{Monad, deployments},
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
const COIN: &str = "0x2222222222222222222222222222222222222222";
const WRAPPER: &str = "0x6666666666666666666666666666666666666666";
const C_COLLATERAL: &str = "0x8181818181818181818181818181818181818181";
const C_DEBT_USD: &str = "0x8282828282828282828282828282828282828282";
const C_SUPPLY: &str = "0x8383838383838383838383838383838383838383";
const C_DEBT_COIN: &str = "0x8484848484848484848484848484848484848484";
const MANAGER_ONE: &str = "0x9191919191919191919191919191919191919191";
const MANAGER_TWO: &str = "0x9292929292929292929292929292929292929292";
const CTOKENS: [&str; 4] = [C_COLLATERAL, C_DEBT_USD, C_SUPPLY, C_DEBT_COIN];

fn addr(s: &str) -> Address {
    Address::from_str(s).unwrap()
}
fn encoded<T: SolCall>(v: T::Return) -> Vec<u8> {
    T::abi_encode_returns(&v)
}
fn amount(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}
fn units(n: u64, decimals: usize) -> U256 {
    U256::from(n) * U256::from(10).pow(U256::from(decimals))
}
fn n_token(i: usize) -> Address {
    Address::repeat_byte(0x50 + i as u8)
}
fn debt_token(i: usize) -> Address {
    Address::repeat_byte(0x70 + i as u8)
}
fn manager(token: &str) -> &'static str {
    if [C_COLLATERAL, C_DEBT_USD].contains(&token) {
        MANAGER_ONE
    } else {
        MANAGER_TWO
    }
}
fn underlying(token: &str) -> &'static str {
    if [C_COLLATERAL, C_DEBT_COIN].contains(&token) {
        COIN
    } else {
        USD
    }
}
fn shares(token: &str) -> U256 {
    match token {
        C_COLLATERAL => units(100, 18),
        C_SUPPLY => units(5, 6),
        _ => U256::ZERO,
    }
}

#[derive(Default)]
struct State {
    failure: AtomicUsize,
    neverland: AtomicBool,
    curvance: AtomicBool,
    rpc_calls: AtomicUsize,
    nested_calls: AtomicUsize,
}
// Failure modes exercise external data rather than mirroring implementation.
const BAD_REGISTRY: usize = 1;
const BAD_SNAPSHOT: usize = 2;
const BAD_COLLATERAL: usize = 3;
const MISSING_COIN_PRICE: usize = 4;
const BAD_DIRECTORY: usize = 5;
const FAILED_ACCRUAL: usize = 6;
const WRONG_BLOCK: usize = 7;
const BAD_NEVERLAND_PROVIDER: usize = 8;
const BAD_WRAPPER_POOL: usize = 9;

struct Fixture {
    server: MockServer,
    state: Arc<State>,
}
impl Fixture {
    async fn new() -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(State::default());
        let mut tokens = vec![
            json!({"chainId":143,"address":USD,"symbol":"USD"}),
            json!({"chainId":143,"address":COIN,"symbol":"COIN"}),
        ];
        for token in CTOKENS
            .into_iter()
            .chain([WRAPPER, deployments::CURVANCE_AUSD_OPTIMIZER])
        {
            tokens.push(json!({"chainId":143,"address":token,"symbol":"RECEIPT"}));
        }
        for i in 0..4 {
            tokens
                .push(json!({"chainId":143,"address":format!("{:#x}",n_token(i)),"symbol":"nUSD"}));
        }
        Mock::given(method("GET"))
            .and(path("/tokens"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tokens":tokens})))
            .mount(&server)
            .await;
        let observed = state.clone();
        Mock::given(method("GET")).and(path_regex("^/prices/current/")).respond_with(move |r:&Request| {
            let mut coins=serde_json::Map::new();
            for key in r.url.path().trim_start_matches("/prices/current/").split(',') {
                if key==format!("monad:{COIN}") && observed.failure.load(Ordering::SeqCst)==MISSING_COIN_PRICE {continue;}
                let (price,decimals)=if key=="coingecko:monad" {(0.02,18)} else if key==format!("monad:{USD}") {(1.0,6)} else if key==format!("monad:{COIN}") {(2.0,18)} else {panic!("Receipt priced instead of underlying: {key}")};
                coins.insert(key.into(),json!({"price":price,"decimals":decimals,"timestamp":Timestamp::now().as_second(),"confidence":0.99}));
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
    fn adapter(&self, neverland: bool, curvance: bool) -> Monad {
        self.state.neverland.store(neverland, Ordering::SeqCst);
        self.state.curvance.store(curvance, Ordering::SeqCst);
        let url = self.server.uri();
        let c: Config = toml::from_str(&format!(
            r#"[[wallets]]
label="Test"
address="{WALLET}"
chains = ["monad"]


[chains.monad]
rpc_url="{url}/rpc"
multicall_batch_size=1
[chains.monad.tokens]
registry_url="{url}/tokens"
[chains.monad.prices]
api_url="{url}"
[chains.monad.protocols]
staking=false
aave=false
morpho=false
uniswap_v3=false
uniswap_v4=false
neverland={neverland}
curvance={curvance}
"#
        ))
        .unwrap();
        let ChainSettings::Monad(chain) = c.chains["monad"].clone() else {
            panic!()
        };
        Monad::new(chain, c.tokens).unwrap()
    }
}

fn rpc(request: &Request, state: &State) -> ResponseTemplate {
    state.rpc_calls.fetch_add(1, Ordering::SeqCst);
    let v: Value = request.body_json().unwrap();
    let result = match v["method"].as_str().unwrap() {
        "eth_chainId" => json!("0x8f"),
        "eth_getBlockByNumber" => {
            let n = u64::from_str_radix(
                v["params"][0].as_str().unwrap().trim_start_matches("0x"),
                16,
            )
            .unwrap();
            json!({"number":format!("0x{n:x}"),"hash":format!("0x{n:064x}"),"timestamp":format!("0x{:x}",Timestamp::now().as_second())})
        }
        "eth_queryLogs" => return ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"Method unavailable in this fixture"}
        })),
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
            // One business read per chunk makes the nested accrual dependency
            // test stronger: it must remain indivisible despite this setting.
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
            encoded::<Multicall3::getChainIdCall>(U256::from(143))
        } else if selector == Multicall3::getBlockNumberCall::SELECTOR {
            encoded::<Multicall3::getBlockNumberCall>(U256::from(
                block + u64::from(failure == WRONG_BLOCK),
            ))
        } else if selector == Multicall3::getEthBalanceCall::SELECTOR {
            encoded::<Multicall3::getEthBalanceCall>(units(1, 18))
        } else {
            let batch = Multicall3::aggregate3Call::abi_decode_validate(&c.callData).unwrap();
            assert_eq!(batch.calls.len(), 4);
            state.nested_calls.fetch_add(1, Ordering::SeqCst);
            let results = batch
                .calls
                .iter()
                .map(|c| read(c, state, block, accrued))
                .collect::<Vec<_>>();
            encoded::<Multicall3::aggregate3Call>(results)
        }
    } else if let Some(i) = deployments::NEVERLAND_MARKETS
        .iter()
        .position(|m| m.provider == target || m.pool == target)
    {
        if failure == BAD_NEVERLAND_PROVIDER
            && selector == DataProvider::ADDRESSES_PROVIDERCall::SELECTOR
        {
            encoded::<DataProvider::ADDRESSES_PROVIDERCall>(Address::ZERO)
        } else {
            neverland_read(i, selector, &c.callData)
        }
    } else if target == deployments::NEVERLAND_WRAPPER_FACTORY {
        if selector == StaticNTokenFactory::POOLCall::SELECTOR {
            encoded::<StaticNTokenFactory::POOLCall>(addr(deployments::NEVERLAND_MARKETS[0].pool))
        } else {
            assert_eq!(
                selector,
                StaticNTokenFactory::getStaticATokensCall::SELECTOR
            );
            encoded::<StaticNTokenFactory::getStaticATokensCall>(vec![addr(WRAPPER)])
        }
    } else if target == WRAPPER && selector == StaticNToken::POOLCall::SELECTOR {
        encoded::<StaticNToken::POOLCall>(if failure == BAD_WRAPPER_POOL {
            Address::ZERO
        } else {
            addr(deployments::NEVERLAND_MARKETS[0].pool)
        })
    } else if target == deployments::CURVANCE_REGISTRY {
        assert_eq!(selector, CentralRegistry::marketManagersCall::SELECTOR);
        encoded::<CentralRegistry::marketManagersCall>(if failure == BAD_DIRECTORY {
            vec![addr(MANAGER_ONE), addr(MANAGER_ONE)]
        } else {
            vec![addr(MANAGER_ONE), addr(MANAGER_TWO)]
        })
    } else if [MANAGER_ONE, MANAGER_TWO].contains(&target.as_str()) {
        if selector == MarketManager::centralRegistryCall::SELECTOR {
            encoded::<MarketManager::centralRegistryCall>(addr(deployments::CURVANCE_REGISTRY))
        } else {
            if selector == MarketManager::assetsOfCall::SELECTOR {
                assert_eq!(
                    MarketManager::assetsOfCall::abi_decode_validate(&c.callData)
                        .unwrap()
                        .account,
                    addr(WALLET)
                );
                // Supply-only C_SUPPLY is deliberately omitted from assetsOf.
                encoded::<MarketManager::assetsOfCall>(if target == MANAGER_ONE {
                    vec![addr(C_COLLATERAL), addr(C_DEBT_USD)]
                } else {
                    vec![addr(C_DEBT_COIN)]
                })
            } else {
                assert_eq!(selector, MarketManager::queryTokensListedCall::SELECTOR);
                encoded::<MarketManager::queryTokensListedCall>(if target == MANAGER_ONE {
                    vec![addr(C_COLLATERAL), addr(C_DEBT_USD)]
                } else {
                    vec![addr(C_SUPPLY), addr(C_DEBT_COIN)]
                })
            }
        }
    } else if (CTOKENS.contains(&target.as_str()) || target == deployments::CURVANCE_AUSD_OPTIMIZER)
        && selector == CToken::centralRegistryCall::SELECTOR
    {
        encoded::<CToken::centralRegistryCall>(if failure == BAD_REGISTRY {
            Address::ZERO
        } else {
            addr(deployments::CURVANCE_REGISTRY)
        })
    } else if CTOKENS.contains(&target.as_str()) && selector == CToken::marketManagerCall::SELECTOR
    {
        encoded::<CToken::marketManagerCall>(addr(manager(&target)))
    } else if CTOKENS.contains(&target.as_str())
        && (selector == CToken::getSnapshotCall::SELECTOR
            || selector == CToken::getSnapshotUpdatedCall::SELECTOR)
    {
        let updated = selector == CToken::getSnapshotUpdatedCall::SELECTOR;
        if updated {
            if failure == FAILED_ACCRUAL {
                return CallResult {
                    success: false,
                    returnData: Vec::new().into(),
                };
            }
            accrued.insert(target.clone());
        }
        let snapshot = AccountSnapshot {
            asset: if failure == BAD_SNAPSHOT {
                Address::ZERO
            } else {
                addr(&target)
            },
            underlying: addr(underlying(&target)),
            decimals: if underlying(&target) == USD { 6 } else { 18 },
            isCollateral: !matches!(target.as_str(), C_DEBT_USD | C_DEBT_COIN),
            collateralPosted: if target == C_COLLATERAL {
                units(if failure == BAD_COLLATERAL { 101 } else { 60 }, 18)
            } else {
                U256::ZERO
            },
            debtBalance: match target.as_str() {
                C_DEBT_USD => units(if updated { 12 } else { 10 }, 6),
                C_DEBT_COIN => units(if updated { 3 } else { 2 }, 18),
                _ => U256::ZERO,
            },
        };
        if updated {
            encoded::<CToken::getSnapshotUpdatedCall>(snapshot)
        } else {
            encoded::<CToken::getSnapshotCall>(snapshot)
        }
    } else if selector == ERC20::balanceOfCall::SELECTOR {
        assert_eq!(
            ERC20::balanceOfCall::abi_decode_validate(&c.callData)
                .unwrap()
                .wallet,
            addr(WALLET)
        );
        let value = if target == USD {
            units(7, 6)
        } else if target == WRAPPER && state.neverland.load(Ordering::SeqCst) {
            units(5, 6)
        } else if target == deployments::CURVANCE_AUSD_OPTIMIZER
            && state.curvance.load(Ordering::SeqCst)
        {
            units(3, 6)
        } else if CTOKENS.contains(&target.as_str()) && state.curvance.load(Ordering::SeqCst) {
            shares(&target)
        } else if state.neverland.load(Ordering::SeqCst) && (0..4).any(|i| c.target == n_token(i)) {
            units(12345, 6)
        } else {
            U256::ZERO
        };
        encoded::<ERC20::balanceOfCall>(value)
    } else if selector == Vault::assetCall::SELECTOR {
        encoded::<Vault::assetCall>(addr(if CTOKENS.contains(&target.as_str()) {
            underlying(&target)
        } else {
            USD
        }))
    } else if selector == CToken::convertToAssetsCall::SELECTOR {
        let q = CToken::convertToAssetsCall::abi_decode_validate(&c.callData)
            .unwrap()
            .shares;
        let value = if CTOKENS.contains(&target.as_str()) {
            assert!(
                accrued.contains(&target),
                "Curvance conversion must follow accrual inside the same eth_call"
            );
            if target == C_COLLATERAL {
                q * U256::from(125) / U256::from(100)
            } else if target == C_SUPPLY {
                q * U256::from(11) / U256::from(10)
            } else {
                q
            }
        } else if target == WRAPPER {
            units(7, 6) + U256::from(500_000)
        } else if target == deployments::CURVANCE_AUSD_OPTIMIZER {
            units(4, 6)
        } else {
            panic!("Unknown conversion {target}")
        };
        encoded::<CToken::convertToAssetsCall>(value)
    } else if selector == Vault::maxWithdrawCall::SELECTOR {
        encoded::<Vault::maxWithdrawCall>(units(100, 6))
    } else if selector == ERC20::decimalsCall::SELECTOR {
        encoded::<ERC20::decimalsCall>(if target == COIN { 18 } else { 6 })
    } else if selector == ERC20::symbolCall::SELECTOR {
        encoded::<ERC20::symbolCall>(if target == COIN {
            "COIN".into()
        } else {
            "USD".into()
        })
    } else {
        panic!(
            "Unexpected contract read {target} {}",
            hex::encode(selector)
        )
    };
    CallResult {
        success: true,
        returnData: data.into(),
    }
}

fn neverland_read(i: usize, selector: &[u8], data: &[u8]) -> Vec<u8> {
    let m = &deployments::NEVERLAND_MARKETS[i];
    if selector == DataProvider::ADDRESSES_PROVIDERCall::SELECTOR {
        encoded::<DataProvider::ADDRESSES_PROVIDERCall>(addr(m.addresses_provider))
    } else if selector == DataProvider::getAllReservesTokensCall::SELECTOR {
        encoded::<DataProvider::getAllReservesTokensCall>(vec![ReserveToken {
            symbol: "USD".into(),
            tokenAddress: addr(USD),
        }])
    } else if selector == DataProvider::getAllATokensCall::SELECTOR {
        encoded::<DataProvider::getAllATokensCall>(vec![ReserveToken {
            symbol: "nUSD".into(),
            tokenAddress: n_token(i),
        }])
    } else if selector == LendingPool::getUserConfigurationCall::SELECTOR {
        encoded::<LendingPool::getUserConfigurationCall>(if i == 0 {
            U256::ZERO
        } else {
            U256::from(3) << 4
        })
    } else if selector == LendingPool::getReserveAddressByIdCall::SELECTOR {
        assert_eq!(
            LendingPool::getReserveAddressByIdCall::abi_decode_validate(data)
                .unwrap()
                .id,
            2
        );
        encoded::<LendingPool::getReserveAddressByIdCall>(addr(USD))
    } else if selector == DataProvider::getReserveTokensAddressesCall::SELECTOR {
        encoded::<DataProvider::getReserveTokensAddressesCall>(
            DataProvider::getReserveTokensAddressesReturn {
                aTokenAddress: n_token(i),
                stableDebtTokenAddress: Address::ZERO,
                variableDebtTokenAddress: debt_token(i),
            },
        )
    } else if selector == DataProvider::getUserReserveDataCall::SELECTOR {
        assert_eq!(
            DataProvider::getUserReserveDataCall::abi_decode_validate(data)
                .unwrap()
                .user,
            addr(WALLET)
        );
        encoded::<DataProvider::getUserReserveDataCall>(DataProvider::getUserReserveDataReturn {
            currentATokenBalance: units(10 + i as u64, 6),
            currentStableDebt: U256::ZERO,
            currentVariableDebt: units(if i == 0 { 0 } else { 2 + i as u64 }, 6),
            principalStableDebt: U256::ZERO,
            scaledVariableDebt: U256::ZERO,
            stableBorrowRate: U256::ZERO,
            liquidityRate: U256::ZERO,
            stableRateLastUpdated: Default::default(),
            usageAsCollateralEnabled: i != 0,
        })
    } else {
        assert_eq!(selector, LendingPool::getUserAccountDataCall::SELECTOR);
        encoded::<LendingPool::getUserAccountDataCall>(LendingPool::getUserAccountDataReturn {
            totalCollateralBase: units(10, 8),
            totalDebtBase: units(if i == 0 { 0 } else { 2 }, 8),
            availableBorrowsBase: U256::ZERO,
            currentLiquidationThreshold: U256::from(8500),
            ltv: U256::from(8000),
            healthFactor: units(2, 18),
        })
    }
}

#[tokio::test]
async fn neverland_tracks_main_and_three_isolated_markets_plus_wrapped_supply_without_aave_enabled()
{
    let f = Fixture::new().await;
    let a = f.adapter(true, false);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("monad", a.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let source = &p.sources[&format!("monad/{WALLET}/Neverland")];
    assert_eq!(source.positions.len(), 5);
    assert_eq!(source.state_cursor, Some(300));
    for m in deployments::NEVERLAND_MARKETS {
        assert!(
            source
                .positions
                .iter()
                .any(|p| p.id == m.pool && p.accounts.contains(&m.provider.into()))
        );
    }
    let unpledged = source
        .positions
        .iter()
        .find(|p| p.id == deployments::NEVERLAND_MARKETS[0].pool)
        .unwrap();
    assert_eq!(unpledged.net_usd, Some(amount("10")));
    assert!(unpledged.components.iter().all(|c| c.kind == "deposit"));
    let wrapped = source.positions.iter().find(|p| p.id == WRAPPER).unwrap();
    assert_eq!(wrapped.net_usd, Some(amount("7.5")));
    assert_eq!(
        source
            .positions
            .iter()
            .map(|p| p.net_usd.unwrap())
            .sum::<Decimal>(),
        amount("41.5")
    );
    assert_eq!(p.total(), amount("48.52"));
    assert!(!p.incomplete());
    assert!(p.sources.keys().all(|k| !k.ends_with("/Aave")));
    assert_eq!(
        p.sources[&format!("monad/{WALLET}/Wallet")].positions.len(),
        2
    );
}

#[tokio::test]
async fn curvance_counts_collateral_once_includes_unpledged_supply_and_accrues_debt_inside_each_batch()
 {
    let f = Fixture::new().await;
    let a = f.adapter(false, true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("monad", a.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let source = &p.sources[&format!("monad/{WALLET}/Curvance")];
    assert_eq!(source.positions.len(), 3);
    let first = source
        .positions
        .iter()
        .find(|p| p.id == MANAGER_ONE)
        .unwrap();
    assert_eq!(first.assets_usd, Some(amount("250")));
    assert_eq!(first.debt_usd, Some(amount("12")));
    assert_eq!(first.net_usd, Some(amount("238")));
    assert!(
        first
            .components
            .iter()
            .any(|c| c.kind == "collateral" && c.amount == amount("75"))
    );
    assert!(
        first
            .components
            .iter()
            .any(|c| c.kind == "deposit" && c.amount == amount("50"))
    );
    let second = source
        .positions
        .iter()
        .find(|p| p.id == MANAGER_TWO)
        .unwrap();
    assert_eq!(second.assets_usd, Some(amount("5.5")));
    assert_eq!(second.debt_usd, Some(amount("6")));
    assert_eq!(second.net_usd, Some(amount("-0.5")));
    assert_eq!(p.total(), amount("248.52"));
    assert_eq!(f.state.nested_calls.load(Ordering::SeqCst), 4);
    assert_eq!(
        p.sources[&format!("monad/{WALLET}/Wallet")].positions.len(),
        2
    );
    assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
}

#[tokio::test]
async fn combined_monad_lending_readers_share_one_block_and_deduplicate_receipts() {
    let f = Fixture::new().await;
    let a = f.adapter(true, true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("monad", a.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), amount("290.02"));
    assert_eq!(p.unpriced(), 0);
    assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
}

#[tokio::test]
async fn missing_curvance_collateral_or_debt_quote_keeps_the_position_unknown() {
    let f = Fixture::new().await;
    f.state.failure.store(MISSING_COIN_PRICE, Ordering::SeqCst);
    let a = f.adapter(false, true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("monad", a.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.unpriced(), 2);
    assert_eq!(p.total(), amount("11.02"));
    let debt = &p.sources[&format!("monad/{WALLET}/Curvance")]
        .positions
        .iter()
        .find(|p| p.id == MANAGER_TWO)
        .unwrap();
    assert!(
        debt.components
            .iter()
            .any(|c| c.kind == "debt" && c.amount == amount("3") && c.price_usd.is_none())
    );
    assert_eq!(debt.net_usd, None);
}

#[tokio::test]
async fn curvance_bad_identity_collateral_directory_accrual_and_block_retain_the_previous_snapshot()
{
    for failure in [
        BAD_REGISTRY,
        BAD_SNAPSHOT,
        BAD_COLLATERAL,
        BAD_DIRECTORY,
        FAILED_ACCRUAL,
        WRONG_BLOCK,
    ] {
        let f = Fixture::new().await;
        let a = f.adapter(false, true);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("monad", a.read_sources(300).await),
            "{:?}",
            p.errors
        );
        let total = p.total();
        f.state.failure.store(failure, Ordering::SeqCst);
        assert!(
            !p.apply_batch("monad", a.read_sources(301).await),
            "failure {failure}"
        );
        assert_eq!(p.total(), total);
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    }
}

#[tokio::test]
async fn neverland_invalid_provider_or_wrapper_pool_retains_the_previous_snapshot() {
    for failure in [BAD_NEVERLAND_PROVIDER, BAD_WRAPPER_POOL] {
        let f = Fixture::new().await;
        let a = f.adapter(true, false);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("monad", a.read_sources(300).await),
            "{:?}",
            p.errors
        );
        let total = p.total();
        f.state.failure.store(failure, Ordering::SeqCst);
        assert!(
            !p.apply_batch("monad", a.read_sources(301).await),
            "failure {failure}"
        );
        assert_eq!(p.total(), total);
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    }
}

#[test]
fn monad_lending_defaults_are_enabled_only_for_monad_and_can_be_switched_off() {
    let c: Config = toml::from_str(&format!(
        "[[wallets]]\nlabel='Test'\naddress='{WALLET}'\nchains = [\"monad\"]\n\n[chains.monad]\n"
    ))
    .unwrap();
    let ChainSettings::Monad(m) = &c.chains["monad"] else {
        panic!()
    };
    assert!(m.protocols.neverland && m.protocols.curvance);
    let c: Config = toml::from_str(&format!("[[wallets]]\nlabel='Test'\naddress='{WALLET}'\nchains = [\"ethereum\"]\n\n[chains.ethereum]\nrpc_url='https://example.invalid'\n[chains.ethereum.protocols]\nneverland=true")).unwrap();
    assert!(
        c.validate()
            .unwrap_err()
            .to_string()
            .contains("only configured for Monad")
    );
}
