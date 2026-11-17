use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_portfolio_tui::{
    chains::solana::{
        SOL_MINT, Solana, TOKEN_PROGRAM,
        protocols::{
            lending::CLOCK,
            lp::accounts::{key_bytes, pda},
        },
    },
    config::{Config, TokenFilter},
    model::Portfolio,
    tracker::ChainAdapter,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};
const BULK: &str = "BULKoNSGzxtCqzwTvg5hFJg8fx6dqZRScyXe5LYMfxrn";
const POOL: &str = "3aUmJDNpMHjkxunQEkHTj2chzyryKoH2uQj6YACLD174";
const PROGRAM: &str = "SPMBzsVUuoHA4Jm6KunbsotaahvVikZs1JyTW6iJvbn";
fn key(n: u8) -> String {
    bs58::encode([n; 32]).into_string()
}
#[tokio::test]
async fn nav_and_balances_use_final_common_slot_even_when_discovery_values_differ() {
    for (verified, missing_pool) in [(true, false), (false, false), (true, true)] {
        let server = MockServer::start().await;
        let cfg: Config = toml::from_str(&format!(
            r#"[[wallets]]
label="Test"
address="{1}"
chains = ["solana"]


[chains.solana]
rpc_url="{0}"
refresh_every_slots=20
poll_interval_ms=1000
commitment="confirmed"
kamino=false
native_stake=false
jup_staking=false
[chains.solana.jupiter]
max_price_age_slots=20
[chains.solana.liquidity]
enabled=false
[chains.solana.lending]
juplend=false
project0=false
save=false
"#,
            server.uri(),
            key(42)
        ))
        .unwrap();
        let mut adapter = Solana::new(
            cfg.chains["solana"].as_solana().unwrap().clone(),
            TokenFilter::default(),
        )
        .unwrap();
        adapter.jupiter.api_url = server.uri();
        Mock::given(method("GET"))
            .and(path("/tokens/v2/tag"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id":BULK,"symbol":"BulkSOL","isVerified":verified},
                {"id":SOL_MINT,"symbol":"SOL","isVerified":true}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/price/v3")).respond_with(|request:&Request| {
            let ids=request.url.query_pairs().find(|(k,_)|k=="ids").unwrap().1.split(',').map(str::to_owned).collect::<BTreeSet<_>>();
            assert!(ids.contains(SOL_MINT));
            ResponseTemplate::new(200).set_body_json(json!({SOL_MINT:{"usdPrice":100,"blockId":299},BULK:{"usdPrice":999,"blockId":1}}))
        }).mount(&server).await;
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        Mock::given(method("POST")).respond_with(move|request:&Request| {
            let body:Value=request.body_json().unwrap();let params=&body["params"];
            let result=match body["method"].as_str().unwrap() {
                "getTokenAccountsByOwner"=>json!({"context":{"slot":101},"value":if params[1]["programId"]==TOKEN_PROGRAM {vec![json!({"pubkey":key(43)})]} else {vec![]}}),
                "getSlot"=>json!(300),
                "getMultipleAccounts"=> {
                    let keys=params[0].as_array().unwrap();let final_read=keys.iter().any(|k|k==CLOCK)&&keys.iter().any(|k|k==&key(42));
                    if final_read {calls.fetch_add(1,Ordering::SeqCst);assert!(keys.iter().any(|k|k==POOL));assert!(keys.iter().any(|k|k==BULK));}
                    let mut b=vec![0;282];b[0]=1;b[162..194].copy_from_slice(&key_bytes(BULK).unwrap());b[226..258].copy_from_slice(&key_bytes(TOKEN_PROGRAM).unwrap());
                    b[258..266].copy_from_slice(&(if final_read {150_000_000_000u64}else{120_000_000_000}).to_le_bytes());
                    b[266..274].copy_from_slice(&100_000_000_000u64.to_le_bytes());b[274..282].copy_from_slice(&10u64.to_le_bytes());
                    let values=keys.iter().map(|k| match k.as_str().unwrap() {
                        wallet if wallet==key(42)=>json!({"owner":"11111111111111111111111111111111","lamports":1_000_000_000u64,"data":["","base64"]}),
                        token if token==key(43)=>json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"account","info":{"owner":key(42),"mint":BULK,"tokenAmount":{"amount":if final_read {"2000000000"}else{"999000000000"},"decimals":9}}}}}),
                        BULK=>json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"mint","info":{"supply":"100000000000","decimals":9,"isInitialized":true,"mintAuthority":pda(PROGRAM,&[&key_bytes(POOL).unwrap(),b"withdraw"]).unwrap()}}}}),
                        POOL if !missing_pool=>json!({"owner":PROGRAM,"data":[STANDARD.encode(&b),"base64"]}),
                        CLOCK=>json!({"owner":"Sysvar1111111111111111111111111111111111111","data":{"parsed":{"info":{"slot":300,"epoch":10,"unixTimestamp":1800000000}}}}),
                        _=>Value::Null,
                    }).collect::<Vec<_>>();
                    json!({"context":{"slot":if final_read {300}else{params[1]["minContextSlot"].as_u64().unwrap()+1}},"value":values})
                },
                other=>panic!("Unexpected RPC {other}"),
            };
            ResponseTemplate::new(200).set_body_json(json!({"result":result}))
        }).mount(&server).await;
        let mut portfolio = Portfolio::default();
        assert!(
            portfolio.apply_batch("solana", adapter.read_sources(100).await),
            "{:?}",
            portfolio.errors
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
        // One fallback token read, one combined mint/pool read, then the final
        // snapshot. Clock is required only at that final observation slot.
        assert_eq!(
            adapter.rpc_statistics().get("getMultipleAccounts"),
            Some(&3)
        );
        let source = portfolio
            .sources
            .values()
            .find(|s| s.source == "Wallet")
            .unwrap();
        assert_eq!(source.state_cursor, Some(300));
        let bulk = source
            .positions
            .iter()
            .find(|p| p.mint.as_deref() == Some(BULK))
            .unwrap();
        assert_eq!(bulk.amount, Some(Decimal::from(2)));
        if verified && !missing_pool {
            assert_eq!(bulk.net_usd, Some(Decimal::from(300)));
            assert_eq!(portfolio.total(), Decimal::from(400));
            assert!(
                bulk.price_source
                    .as_ref()
                    .unwrap()
                    .contains("state slot 300")
            );
            assert!(!portfolio.incomplete());
        } else {
            assert!(bulk.net_usd.is_none());
            assert_eq!(portfolio.total(), Decimal::from(100));
        }
        if missing_pool {
            assert!(bulk.details.contains("On-chain NAV unavailable"));
        }
    }
}
