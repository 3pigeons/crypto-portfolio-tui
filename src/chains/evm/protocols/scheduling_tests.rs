use super::*;
use crate::{
    chains::evm::{network::Network, rpc::Block},
    config::{ChainSettings, Config},
};
use alloy_primitives::{B256, hex};
use alloy_sol_types::SolValue;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

#[tokio::test]
async fn morpho_wallet_requests_overlap_independent_protocol_rpc_and_each_other() {
    let server = MockServer::start().await;
    let morpho = Arc::new(Mutex::new(Vec::new()));
    let rpc = Arc::new(Mutex::new(None));
    let observed = morpho.clone();
    Mock::given(method("POST"))
        .and(path("/morpho"))
        .respond_with(move |_: &Request| {
            observed.lock().unwrap().push(Instant::now());
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(800))
                .set_body_json(json!({"data":{"userByAddress":null}}))
        })
        .expect(2)
        .mount(&server)
        .await;
    let observed = rpc.clone();
    Mock::given(method("POST")).and(path("/rpc"))
        .respond_with(move |request: &Request| {
            *observed.lock().unwrap() = Some(Instant::now());
            let body: Value = request.body_json().unwrap();
            assert_eq!(body["method"], "eth_call");
            assert_eq!(body["params"][1]["requireCanonical"], true);
            let results = vec![
                U256::from(143).abi_encode(), U256::from(300).abi_encode(),
                Address::from_str(crate::chains::monad::deployments::V3_FACTORY).unwrap().abi_encode(),
                U256::ZERO.abi_encode(), U256::ZERO.abi_encode(),
            ].into_iter().map(|data| CallResult { success:true, returnData:data.into() }).collect::<Vec<_>>();
            ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,
                "result":hex::encode_prefixed(super::super::abi::Multicall3::aggregate3Call::abi_encode_returns(&results))
            }))
        }).expect(1).mount(&server).await;
    let url = server.uri();
    let config: Config = toml::from_str(&format!(
        r#"[[wallets]]
label="one"
address="0x0000000000000000000000000000000000000001"
chains = ["monad"]

[[wallets]]
label="two"
address="0x0000000000000000000000000000000000000002"
chains = ["monad"]


[chains.monad]
rpc_url="{url}/rpc"
[chains.monad.protocols]
staking=false
curvance=false
neverland=false
aave=false
uniswap_v3=true
uniswap_v4=false
morpho_api_url="{url}/morpho"
"#
    ))
    .unwrap();
    let ChainSettings::Monad(chain) = &config.chains["monad"] else {
        panic!()
    };
    let adapter = Evm::for_network(chain.evm_config(), config.tokens, Network::Monad).unwrap();
    let block = Block {
        number: 300,
        hash: B256::repeat_byte(3),
        timestamp: jiff::Timestamp::now().as_second() as u64,
    };
    let mut registry = Registry {
        tokens: BTreeMap::new(),
        error: None,
    };
    let result = adapter
        .read_protocols(&block, &mut registry, &mut Default::default(), &[])
        .await
        .unwrap();
    assert!(result.positions.is_empty());
    let starts = morpho.lock().unwrap();
    assert_eq!(starts.len(), 2);
    assert!(
        starts[1] < starts[0] + Duration::from_millis(800),
        "Wallet API requests were serialized"
    );
    assert!(
        rpc.lock().unwrap().unwrap() < starts[0] + Duration::from_millis(800),
        "RPC waited for Morpho API"
    );
}

#[tokio::test]
async fn price_chunks_overlap_with_a_two_request_bound_and_keep_all_quotes() {
    let server = MockServer::start().await;
    let starts = Arc::new(Mutex::new(Vec::new()));
    let observed = starts.clone();
    Mock::given(method("GET")).respond_with(move |request: &Request| {
        observed.lock().unwrap().push(Instant::now());
        let ids = request.url.path().trim_start_matches("/prices/current/").split(',').collect::<Vec<_>>();
        assert!(ids.len() <= 50);
        let coins = ids.into_iter().map(|id| (id.to_owned(),json!({"price":1,"confidence":1,"timestamp":jiff::Timestamp::now().as_second(),"decimals":18})))
            .collect::<serde_json::Map<_,_>>();
        ResponseTemplate::new(200).set_delay(Duration::from_millis(600)).set_body_json(json!({"coins":coins}))
    }).expect(3).mount(&server).await;
    let url = server.uri();
    let config: Config = toml::from_str(&format!(
        r#"[[wallets]]
label="one"
address="0x0000000000000000000000000000000000000001"
chains = ["ethereum"]


[chains.ethereum]
rpc_url="{url}"
[chains.ethereum.prices]
api_url="{url}"
"#
    ))
    .unwrap();
    let ChainSettings::Ethereum(chain) = config.chains["ethereum"].clone() else {
        panic!()
    };
    let adapter = Evm::new(chain, config.tokens).unwrap();
    let requested = (1..=120).map(|n| format!("0x{n:040x}")).collect();
    assert_eq!(adapter.fetch_prices(&requested).await.unwrap().len(), 120);
    let starts = starts.lock().unwrap();
    assert!(starts[1] < starts[0] + Duration::from_millis(600));
    assert!(starts[2] >= starts[0] + Duration::from_millis(600));
}

#[tokio::test]
async fn all_evm_networks_share_ready_rounds_and_keep_owned_session_updates_across_chunk_sizes() {
    use crate::chains::{
        evm::abi::{ARBSYS, ArbSys, Multicall3},
        monad::staking::abi::Staking,
    };
    use alloy_sol_types::SolCall;
    for network in [
        Network::Ethereum,
        Network::Arbitrum,
        Network::Avalanche,
        Network::Base,
        Network::Monad,
        Network::Bsc,
        Network::Robinhood,
    ] {
        for chunk_size in [150, 2] {
            let server = MockServer::start().await;
            let gmx = matches!(network, Network::Arbitrum | Network::Avalanche);
            let staking = network == Network::Monad;
            let business_calls = 5 + if gmx { 2 } else { 0 } + usize::from(staking);
            Mock::given(method("POST"))
                .respond_with(move |request: &Request| {
                    let body: Value = request.body_json().unwrap();
                    assert_eq!(body["method"], "eth_call");
                    assert_eq!(body["params"][1], json!({"blockHash":format!("{:#x}", B256::repeat_byte(3)),"requireCanonical":true}));
                    let bytes = hex::decode(body["params"][0]["data"].as_str().unwrap()).unwrap();
                    let batch = Multicall3::aggregate3Call::abi_decode_validate(&bytes).unwrap();
                    assert!(batch.calls.len() <= chunk_size + 2);
                    assert_eq!(batch.calls[0].callData[..4], Multicall3::getChainIdCall::SELECTOR);
                    let height = if network.uses_arbitrum_block_numbers() {ArbSys::arbBlockNumberCall::SELECTOR} else {Multicall3::getBlockNumberCall::SELECTOR};
                    assert_eq!(batch.calls[1].callData[..4], height);
                    if network.uses_arbitrum_block_numbers() {
                        assert_eq!(format!("{:#x}", batch.calls[1].target), ARBSYS);
                    }
                    let results = batch.calls.iter().enumerate().map(|(index, call)| {
                        let selector = &call.callData[..4];
                        let data = if index == 0 {U256::from(network.chain_id()).abi_encode()}
                            else if index == 1 {U256::from(300).abi_encode()}
                            else if selector == uniswap::PositionManager::factoryCall::SELECTOR {
                                Address::from_str(network.v3_factory()).unwrap().abi_encode()
                            } else if selector == uniswap_v4::PositionManagerV4::poolManagerCall::SELECTOR {
                                Address::from_str(network.v4_pool_manager()).unwrap().abi_encode()
                            } else if selector == Staking::getDelegationsCall::SELECTOR {
                                Staking::getDelegationsCall::abi_encode_returns(&Staking::getDelegationsReturn {
                                    isDone:true, nextValId:0, valIds:vec![]
                                })
                            } else {
                                assert!(selector == uniswap::PositionManager::balanceOfCall::SELECTOR
                                    || selector == gmx::abi::DataStore::getAddressCountCall::SELECTOR);
                                U256::ZERO.abi_encode()
                            };
                        CallResult {success:true, returnData:data.into()}
                    }).collect::<Vec<_>>();
                    ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":1,
                        "result":hex::encode_prefixed(Multicall3::aggregate3Call::abi_encode_returns(&results))}))
                })
                .expect((2 * business_calls.div_ceil(chunk_size)) as u64)
                .mount(&server).await;
            let config = toml::from_str(&format!(
                r#"
rpc_url="{}"
multicall_batch_size={chunk_size}
wallets=[{{label="sample",address="0x0000000000000000000000000000000000000001"}}]
[protocols]
morpho=false
spark=false
maple=false
fluid=false
pendle=false
curve=false
convex=false
aave=false
compound_v3=false
compound_markets=[]
aave_markets=[]
gmx={gmx}
monad_staking={staking}
"#,
                server.uri()
            ))
            .unwrap();
            let reader = Evm::for_network(config, Default::default(), network).unwrap();
            let mut registry = Registry {
                tokens: Default::default(),
                error: None,
            };
            let mut discovery = crate::chains::evm::reconciliation::SessionDiscovery::default();
            let activity = [crate::chains::evm::reconciliation::WalletActivity::default()];
            let block = Block {
                number: 300,
                hash: B256::repeat_byte(3),
                timestamp: jiff::Timestamp::now().as_second() as u64,
            };
            for _ in 0..2 {
                let read = reader
                    .read_protocols(&block, &mut registry, &mut discovery, &activity)
                    .await
                    .unwrap();
                assert!(read.positions.is_empty());
                assert_eq!(discovery.uniswap_v4_ids.as_ref().unwrap().len(), 1);
                assert_eq!(discovery.gmx_catalog.is_some(), gmx);
                assert_eq!(
                    read.notices
                        .iter()
                        .any(|n| n.starts_with("Native MON staking coverage incomplete")),
                    staking
                );
            }
        }
    }
}
