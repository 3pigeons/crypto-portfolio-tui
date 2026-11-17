//! Scheduling tests use actual HTTP requests: registry and snapshot response
//! delays expose accidental serial waits without depending on RPC performance.
use crypto_portfolio_tui::{
    chains::solana::{SOL_MINT, Solana, TOKEN_PROGRAM},
    config::Config,
    model::Portfolio,
    tracker::ChainAdapter,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

fn key(n: u8) -> String {
    bs58::encode([n; 32]).into_string()
}
fn token(mint: &str, raw: &str) -> Value {
    json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"account","info":{
        "mint":mint,"owner":key(42),"tokenAmount":{"amount":raw,"decimals":0}
    }}}})
}
async fn adapter(server: &MockServer) -> Solana {
    let config: Config = toml::from_str(&format!(
        r#"[[wallets]]
label="Test"
address="{1}"
chains = ["solana"]


[chains.solana]
rpc_url="{0}"
refresh_every_slots=20
kamino=false
native_stake=false
jup_staking=false
[chains.solana.lending]
juplend=false
project0=false
save=false
[chains.solana.liquidity]
enabled=false
"#,
        server.uri(),
        key(42)
    ))
    .unwrap();
    let mut adapter = Solana::new(
        config.chains["solana"].as_solana().unwrap().clone(),
        config.tokens,
    )
    .unwrap();
    adapter.jupiter.api_url = server.uri();
    adapter
}
#[derive(Default)]
struct Observations {
    registry_started: Option<Instant>,
    discovery_started: Option<Instant>,
    snapshot_started: Vec<Instant>,
    price_started: Vec<Instant>,
    price_batches: Vec<BTreeSet<String>>,
}

#[tokio::test]
async fn bootstrap_overlaps_discovery_and_snapshot_overlaps_prices_with_one_atomic_publish() {
    run_refreshes(false, 2).await;
}
#[tokio::test]
async fn a_mint_changed_at_the_final_slot_gets_its_own_price_before_publication() {
    run_refreshes(true, 1).await;
}
async fn run_refreshes(change_mint: bool, refreshes: usize) {
    let server = MockServer::start().await;
    let observations = Arc::new(Mutex::new(Observations::default()));
    let registry_observations = observations.clone();
    Mock::given(method("GET"))
        .and(path("/tokens/v2/tag"))
        .respond_with(move |_: &Request| {
            registry_observations.lock().unwrap().registry_started = Some(Instant::now());
            ResponseTemplate::new(200)
                // Let Jupiter's two-second keyless request interval elapse
                // during bootstrap. The assertions below measure pipeline
                // overlap, independently of quota timing at the boundary.
                .set_delay(Duration::from_secs(2))
                .set_body_json(json!([
                    {"id":key(1),"symbol":"FIRST","isVerified":true},
                    {"id":key(2),"symbol":"SECOND","isVerified":true}
                ]))
        })
        .expect(1)
        .mount(&server)
        .await;
    let price_observations = observations.clone();
    Mock::given(method("GET")).and(path("/price/v3")).respond_with(move|request:&Request| {
        let ids=request.url.query_pairs().find(|(k,_)|k=="ids").unwrap().1.split(',').map(str::to_owned).collect::<BTreeSet<_>>();
        let mut observations=price_observations.lock().unwrap();
        observations.price_started.push(Instant::now());observations.price_batches.push(ids.clone());
        let prices=ids.iter().map(|mint| (mint.clone(),json!({"usdPrice":if mint==SOL_MINT {100}else if mint==&key(1) {5}else{7},"blockId":300}))).collect::<serde_json::Map<_,_>>();
        ResponseTemplate::new(200).set_body_json(Value::Object(prices))
    }).expect(if change_mint{2}else{refreshes as u64}).mount(&server).await;
    let rpc_observations = observations.clone();
    Mock::given(method("POST")).respond_with(move|request:&Request| {
        let body:Value=request.body_json().unwrap();let params=&body["params"];
        let mut delay=Duration::ZERO;
        let result=match body["method"].as_str().unwrap() {
            "getTokenAccountsByOwner"=> {
                assert_eq!(params[2]["encoding"],"jsonParsed");
                rpc_observations.lock().unwrap().discovery_started.get_or_insert(Instant::now());
                json!({"context":{"slot":101},"value":if params[1]["programId"]==TOKEN_PROGRAM {
                    vec![json!({"pubkey":key(43),"account":token(&key(1),"999")})]
                }else{vec![]}})
            },
            "getSlot"=>json!(300),
            "getMultipleAccounts"=> {
                let keys=params[0].as_array().unwrap();
                let is_snapshot=keys.iter().any(|k|k==&key(43));
                if is_snapshot {
                    assert_eq!(keys.len(),2); // Wallet and token, never a preliminary balance read.
                    rpc_observations.lock().unwrap().snapshot_started.push(Instant::now());
                    delay=Duration::from_secs(1);
                }
                let values=keys.iter().map(|k| if k==&key(42) {
                    json!({"owner":"11111111111111111111111111111111","lamports":1_000_000_000u64})
                }else if k==&key(43) {
                    token(&key(if change_mint{2}else{1}),"2")
                }else if k==&key(1) {
                    json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"mint","info":{"decimals":0,"supply":"1000","mintAuthority":null}}}})
                }else{panic!("Unexpected account")}).collect::<Vec<_>>();
                json!({"context":{"slot":if is_snapshot{300}else{params[1]["minContextSlot"].as_u64().unwrap()+1}},"value":values})
            },
            other=>panic!("Unexpected RPC {other}"),
        };
        ResponseTemplate::new(200).set_delay(delay).set_body_json(json!({"result":result}))
    }).mount(&server).await;
    let adapter = adapter(&server).await;
    let mut portfolio = Portfolio::default();
    for _ in 0..refreshes {
        assert!(
            portfolio.apply_batch("solana", adapter.read_sources(100).await),
            "{:?}",
            portfolio.errors
        );
        assert_eq!(
            portfolio.total(),
            Decimal::from(if change_mint { 114 } else { 110 })
        );
        assert!(
            portfolio
                .sources
                .values()
                .all(|s| s.state_cursor == Some(300))
        );
        assert!(!portfolio.incomplete());
        portfolio.sample();
    }
    assert_eq!(portfolio.history.len(), refreshes);
    // Parsed inventory is reused, and native wallets join the mint batch:
    // one preliminary account read plus one final snapshot per refresh.
    assert_eq!(
        adapter.rpc_statistics().get("getMultipleAccounts"),
        Some(&(2 * refreshes as u64))
    );
    let observations = observations.lock().unwrap();
    assert!(
        observations.discovery_started.unwrap()
            < observations.registry_started.unwrap() + Duration::from_secs(1),
        "Discovery waited for bootstrap"
    );
    assert!(
        observations.price_started[0] < observations.snapshot_started[0] + Duration::from_secs(1),
        "Prices waited for the balance snapshot"
    );
    assert_eq!(observations.snapshot_started.len(), refreshes);
    assert_eq!(
        observations.price_batches[0],
        BTreeSet::from([SOL_MINT.into(), key(1)])
    );
    if change_mint {
        assert_eq!(observations.price_batches[1], BTreeSet::from([key(2)]));
    }
}

#[tokio::test]
async fn protocol_program_scans_share_one_serial_queue() {
    let server = MockServer::start().await;
    let starts = Arc::new(Mutex::new(Vec::new()));
    let observed = starts.clone();
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            assert_eq!(body["method"], "getProgramAccounts");
            observed.lock().unwrap().push(Instant::now());
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(200))
                .set_body_json(json!({"result": {"value": []}}))
        })
        .expect(2)
        .mount(&server)
        .await;
    let adapter = adapter(&server).await;
    let (first, second) = tokio::join!(
        adapter.rpc("getProgramAccounts", json!([key(1), {}])),
        adapter.rpc("getProgramAccounts", json!([key(2), {}])),
    );
    first.unwrap();
    second.unwrap();
    let starts = starts.lock().unwrap();
    assert_eq!(starts.len(), 2);
    assert!(starts[1].duration_since(starts[0]) >= Duration::from_millis(200));
    assert_eq!(adapter.rpc_statistics().get("getProgramAccounts"), Some(&2));
}

#[tokio::test]
async fn owner_scans_start_before_token_inventory_finishes_without_duplicate_scans() {
    let server = MockServer::start().await;
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::watch,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rpc_url = format!("http://{}", listener.local_addr().unwrap());
    let (scans, _) = watch::channel(0usize);
    let observed = requests.clone();
    let service = tokio::spawn(async move {
        let mut handlers = tokio::task::JoinSet::new();
        for _ in 0..9 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let scans = scans.clone();
            let observed = observed.clone();
            handlers.spawn(async move {
                let mut bytes = Vec::new();
                let mut buffer = [0; 4096];
                let header_end = loop {
                    if let Some(at) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
                        break at + 4;
                    }
                    let count = stream.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    bytes.extend_from_slice(&buffer[..count]);
                };
                let headers = std::str::from_utf8(&bytes[..header_end]).unwrap();
                let length: usize = headers.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse().unwrap())
                }).unwrap();
                while bytes.len() < header_end + length {
                    let count = stream.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    bytes.extend_from_slice(&buffer[..count]);
                }
                let body: Value = serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap();
                let params = &body["params"];
                let result = match body["method"].as_str().unwrap() {
                    "getTokenAccountsByOwner" => {
                        observed.lock().unwrap().push("tokens".into());
                        // Inventory cannot finish until every independent owner
                        // scan has started. Two remaining transport slots let
                        // the scans progress under the production budget.
                        scans.subscribe().wait_for(|count| *count == 5).await.unwrap();
                        json!({"context":{"slot":101},"value":[]})
                    }
                    "getProgramAccounts" => {
                        observed.lock().unwrap().push(params[0].as_str().unwrap().into());
                        scans.send_modify(|count| *count += 1);
                        json!({"context":{"slot":102},"value":[]})
                    }
                    "getMultipleAccounts" => {
                        observed.lock().unwrap().push("accounts".into());
                        let values = params[0].as_array().unwrap().iter().map(|address| {
                            assert_eq!(address, &key(42));
                            json!({"owner":"11111111111111111111111111111111","lamports":0})
                        }).collect::<Vec<_>>();
                        json!({"context":{"slot":300},"value":values})
                    }
                    other => panic!("Unexpected RPC {other}"),
                };
                let body = serde_json::to_string(&json!({"result":result})).unwrap();
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                stream.write_all(response.as_bytes()).await.unwrap();
            });
        }
        while let Some(result) = handlers.join_next().await {
            result.unwrap();
        }
    });
    let mut adapter = adapter(&server).await;
    adapter.config.native_stake = true;
    adapter.config.jupiter.nav_fallback = false;
    adapter.config.lending.project0 = true;
    adapter.config.lending.save = true;
    adapter.config.liquidity.enabled = true;
    adapter.config.liquidity.meteora = true;
    adapter.config.liquidity.kamino = true;
    adapter.config.rpc_url = rpc_url;
    // Reconstruct so adapter settings apply; the origin budget remains active.
    let adapter = Solana::new(adapter.config, adapter.filter).unwrap();
    let result =
        tokio::time::timeout(Duration::from_secs(10), adapter.onchain_sources(100, None)).await;
    if result.is_err() {
        service.abort();
    }
    let result = result
        .expect("Owner scans must progress while inventory is blocked")
        .unwrap();
    service.await.unwrap();
    assert!(
        result
            .sources
            .iter()
            .all(|source| source.state_cursor == Some(300))
    );
    let requests = requests.lock().unwrap();
    let first_accounts = requests.iter().position(|name| name == "accounts").unwrap();
    let expected = [
        crypto_portfolio_tui::chains::solana::protocols::lp::accounts::DLMM,
        crypto_portfolio_tui::chains::solana::protocols::lending::project0::PROGRAM,
        crypto_portfolio_tui::chains::solana::protocols::positions::stake::PROGRAM,
        crypto_portfolio_tui::chains::solana::protocols::positions::save::PROGRAM,
        crypto_portfolio_tui::chains::solana::protocols::positions::kamino_liquidity::FARMS,
    ];
    for program in expected {
        let position = requests.iter().position(|name| name == program).unwrap();
        assert!(
            position < first_accounts,
            "Owner discovery waited for token/mint reads: {requests:?}"
        );
        assert_eq!(requests.iter().filter(|name| *name == program).count(), 1);
    }
    assert_eq!(adapter.rpc_statistics().get("getProgramAccounts"), Some(&5));
    assert_eq!(
        adapter.rpc_statistics().get("getMultipleAccounts"),
        Some(&2)
    );
}

#[tokio::test]
async fn nft_and_lending_metadata_probes_share_the_mint_batch() {
    use crypto_portfolio_tui::chains::solana::protocols::{
        lending::juplend,
        lp::accounts::{ORCA, ORCA_IMMUTABLE, key_bytes, pda},
    };
    let server = MockServer::start().await;
    let batches = Arc::new(Mutex::new(Vec::<BTreeSet<String>>::new()));
    let observed = batches.clone();
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let params = &body["params"];
            let result = match body["method"].as_str().unwrap() {
                "getTokenAccountsByOwner" => json!({"context":{"slot":101},"value":
                    if params[1]["programId"] == TOKEN_PROGRAM {
                        vec![json!({"pubkey":key(43),"account":token(&key(1),"1")})]
                    } else { vec![] }
                }),
                "getMultipleAccounts" => {
                    let keys = params[0].as_array().unwrap();
                    observed
                        .lock()
                        .unwrap()
                        .push(keys.iter().map(|v| v.as_str().unwrap().into()).collect());
                    let values = keys.iter().map(|address| {
                        if address == &key(42) {
                            json!({"owner":"11111111111111111111111111111111","lamports":0})
                        } else if address == &key(43) {
                            token(&key(1),"1")
                        } else if address == &key(1) {
                            json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"mint","info":{
                                "decimals":0,"mintAuthority":null,"supply":"1"
                            }}}})
                        } else { Value::Null }
                    }).collect::<Vec<_>>();
                    json!({"context":{"slot":300},"value":values})
                }
                other => panic!("Unexpected RPC {other}"),
            };
            ResponseTemplate::new(200).set_body_json(json!({"result":result}))
        })
        .mount(&server)
        .await;
    let mut adapter = adapter(&server).await;
    adapter.config.jupiter.nav_fallback = false;
    adapter.config.lending.juplend = true;
    adapter.config.liquidity.enabled = true;
    adapter.config.liquidity.orca = true;
    adapter.config.liquidity.meteora = false;
    adapter.config.liquidity.raydium = false;
    adapter.config.liquidity.pumpswap = false;
    adapter.config.liquidity.kamino = false;
    adapter.onchain_sources(100, None).await.unwrap();
    let batches = batches.lock().unwrap();
    assert_eq!(
        batches.len(),
        2,
        "NFT probes added a separate account-read round"
    );
    assert!(batches[0].contains(&key(1)) && batches[0].contains(&key(42)));
    assert!(batches[0].contains(&juplend::metadata_key(&key(1)).unwrap()));
    for program in [ORCA, ORCA_IMMUTABLE] {
        for seed in [b"position".as_slice(), b"position_bundle".as_slice()] {
            assert!(
                batches[0].contains(&pda(program, &[seed, &key_bytes(&key(1)).unwrap()]).unwrap())
            );
        }
    }
    assert_eq!(batches[1], BTreeSet::from([key(42), key(43)]));
}

#[tokio::test]
async fn selected_solana_wallet_limits_discovery_snapshot_and_kamino_requests() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tokens/v2/tag"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET")).and(path(format!("/portfolio/{}", key(42))))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "lending":[],"multiply":[],"sections":{
                "lending":{"indexed":false,"positionsRefreshedOn":null,"pricesRefreshedOn":null,"appliedSlot":300,"errors":[]},
                "multiply":{"indexed":false,"positionsRefreshedOn":null,"pricesRefreshedOn":null,"appliedSlot":300,"errors":[]}
            }
        }))).expect(2).mount(&server).await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            let body: Value = request.body_json().unwrap();
            let result = match body["method"].as_str().unwrap() {
                "getTokenAccountsByOwner" => {
                    assert_eq!(body["params"][0], key(42));
                    json!({"context":{"slot":300},"value":[]})
                }
                "getMultipleAccounts" => {
                    let keys = body["params"][0].as_array().unwrap();
                    assert!(keys.iter().all(|account| account != &key(43)));
                    let accounts: Vec<_> = keys
                        .iter()
                        .map(|account| {
                            if account == &key(42) {
                                json!({"lamports":0,"owner":"11111111111111111111111111111111"})
                            } else {
                                Value::Null
                            }
                        })
                        .collect();
                    json!({"context":{"slot":300},"value":accounts})
                }
                method => panic!("Unexpected scoped Solana request {method}"),
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"jsonrpc":"2.0","id":body["id"],"result":result}))
        })
        .mount(&server)
        .await;
    let mut adapter = adapter(&server).await;
    adapter.api_url = server.uri();
    adapter.config.kamino = true;
    adapter.config.jupiter.nav_fallback = false;
    adapter
        .config
        .wallets
        .push(crypto_portfolio_tui::config::Wallet {
            label: "Other".into(),
            address: key(43),
        });
    assert!(adapter.for_wallet(&key(44)).is_none());
    let selected = adapter.for_wallet(&key(42)).unwrap();
    let mut portfolio = Portfolio::default();
    for _ in 0..2 {
        assert!(
            portfolio.apply_scoped_batch(
                "solana",
                Some(&key(42)),
                selected.read_sources(300).await
            ),
            "{:?}",
            portfolio.errors
        );
        assert!(
            portfolio
                .sources
                .values()
                .all(|source| source.wallet == key(42))
        );
    }
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.url.path() == "/tokens/v2/tag")
            .count(),
        1
    );
    assert!(
        requests
            .iter()
            .all(|request| !String::from_utf8_lossy(&request.body).contains(&key(43)))
    );
}
