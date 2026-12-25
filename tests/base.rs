#[path = "support/evm_network.rs"]
mod fixture;
use crypto_portfolio_tui::{
    chains::{
        base::deployments,
        ethereum::Ethereum,
        evm::{abi::NATIVE_ETH, network::Network, prices},
    },
    config::{ChainSettings, Config},
    model::Portfolio,
    tracker::{self, ChainAdapter},
};
use fixture::*;
use rust_decimal::Decimal;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn base_wallets_use_base_tokens_prices_and_one_guarded_block() {
    let fixture = Fixture::for_network(Network::Base).await;
    let adapter = fixture.adapter(false);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("base", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), amount("4106"));
    let wallet = &p.sources[&format!("base/{WALLET}/Wallet")];
    assert_eq!(wallet.state_cursor, Some(300));
    assert!(wallet.positions.iter().any(|p| p.name == "BASE-TOKEN"));
    assert!(!wallet.positions.iter().any(|p| p.name == "ETH-TOKEN"));
    assert!(
        fixture
            .state
            .quotes
            .lock()
            .unwrap()
            .iter()
            .all(|q| q.starts_with("base:") || q == "coingecko:ethereum")
    );
    assert!(!fixture.state.targets.lock().unwrap().contains(ETH_ONLY));
}

#[tokio::test]
async fn base_protocols_verify_base_deployments_subtract_debt_and_deduplicate_receipts() {
    let fixture = Fixture::for_network(Network::Base).await;
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("base", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let aave = &p.sources[&format!("base/{WALLET}/Aave")].positions[0];
    assert_eq!(aave.assets_usd, Some(amount("50")));
    assert_eq!(aave.debt_usd, Some(amount("20")));
    assert_eq!(aave.net_usd, Some(amount("30")));
    let morpho = &p.sources[&format!("base/{WALLET}/Morpho Vaults")].positions[0];
    assert_eq!(morpho.net_usd, Some(amount("7")));
    let v4 = &p.sources[&format!("base/{WALLET}/Uniswap v4")].positions[0];
    assert!(v4.net_usd.unwrap() > Decimal::ZERO);
    assert!(v4.accounts.contains(&deployments::V4_MANAGER.into()));
    let wallet = &p.sources[&format!("base/{WALLET}/Wallet")];
    assert!(
        !wallet
            .positions
            .iter()
            .any(|p| p.id == ATOKEN || p.id == VAULT)
    );
    let targets = fixture.state.targets.lock().unwrap();
    for market in deployments::COMPOUND_MARKETS {
        assert!(targets.contains(market.comet));
    }
    assert!(targets.contains(deployments::MORPHO_V1_FACTORY));
    assert!(targets.contains(deployments::MORPHO_V2_FACTORY));
    assert!(
        !targets
            .contains(crypto_portfolio_tui::chains::ethereum::protocols::morpho::VAULT_V1_FACTORY)
    );
    assert!(
        !targets.contains(crypto_portfolio_tui::chains::ethereum::protocols::uniswap::V3_MANAGER)
    );
}

#[tokio::test]
async fn unsupported_morpho_indexing_is_unknown_coverage_and_cannot_discard_learned_claims() {
    let fixture = Fixture::for_network(Network::Base).await;
    fixture.state.morpho_api_error.store(1, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("base", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert!(p.sources.keys().any(|key| key.ends_with("/Aave")));
    assert!(!p.sources.keys().any(|key| key.ends_with("/Morpho Vaults")));
    assert!(
        p.sources
            .values()
            .flat_map(|source| &source.notices)
            .any(|notice| notice.contains("Morpho positions are unknown"))
    );
    assert!(p.incomplete());
    fixture.state.morpho_api_error.store(0, Ordering::SeqCst);
    assert!(p.apply_batch("base", adapter.read_sources(301).await));
    assert_eq!(
        p.sources[&format!("base/{WALLET}/Morpho Vaults")].positions[0].net_usd,
        Some(amount("7"))
    );
    let previous = serde_json::to_value(&p.sources).unwrap();
    for error in [1, 2] {
        fixture
            .state
            .morpho_api_error
            .store(error, Ordering::SeqCst);
        assert!(!p.apply_batch("base", adapter.read_sources(302).await));
        assert_eq!(serde_json::to_value(&p.sources).unwrap(), previous);
    }
    let fresh = fixture.adapter(true);
    fixture.state.morpho_api_error.store(2, Ordering::SeqCst);
    assert!(!Portfolio::default().apply_batch("base", fresh.read_sources(300).await));
}

#[tokio::test]
async fn base_legacy_morpho_vaults_require_canonical_membership_and_preserve_receipt_deduplication()
{
    let fixture = Fixture::for_network(Network::Base).await;
    fixture
        .state
        .legacy_morpho_vault
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("base", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(
        p.sources[&format!("base/{WALLET}/Morpho Vaults")].positions[0].net_usd,
        Some(amount("7"))
    );
    assert!(
        !p.sources[&format!("base/{WALLET}/Wallet")]
            .positions
            .iter()
            .any(|position| position.id == VAULT)
    );
    let previous = p.total();
    fixture.state.bad_factory.store(true, Ordering::SeqCst);
    assert!(!p.apply_batch("base", adapter.read_sources(301).await));
    assert_eq!(p.total(), previous);
    assert!(
        p.sources
            .values()
            .all(|source| source.state_cursor == Some(300))
    );
}

#[tokio::test]
async fn base_failures_cannot_publish_wrong_chain_block_reorg_or_factory_state() {
    let fixture = Fixture::for_network(Network::Base).await;
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("base", adapter.read_sources(300).await));
    let before = p.total();
    for flag in [
        &fixture.state.wrong_chain,
        &fixture.state.wrong_block,
        &fixture.state.reorg,
        &fixture.state.bad_factory,
    ] {
        flag.store(true, Ordering::SeqCst);
        assert!(!p.apply_batch("base", adapter.read_sources(301).await));
        assert_eq!(p.total(), before);
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
        flag.store(false, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn missing_base_quote_cannot_be_filled_with_an_ethereum_quote_for_the_same_address() {
    let fixture = Fixture::for_network(Network::Base).await;
    fixture.state.missing_quote.store(true, Ordering::SeqCst);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("base", fixture.adapter(false).read_sources(300).await));
    assert_eq!(p.unpriced(), 1);
    assert_eq!(p.total(), amount("4100"));
}

#[test]
fn base_config_has_distinct_defaults_and_rejects_ethereum_protocol_fields_and_duplicate_wallets() {
    let mut config: Config = toml::from_str(&format!(
        "[[wallets]]\nlabel='Base'\naddress='{WALLET}'\nchains = [\"base\"]\n\n[chains.base]\n"
    ))
    .unwrap();
    config.validate().unwrap();
    let runtime = tracker::adapters(&config).unwrap().remove(0);
    assert_eq!(runtime.id, "base");
    assert_eq!(runtime.refresh_every, 25);
    assert_eq!(runtime.poll_interval.as_millis(), 2000);
    let ChainSettings::Base(chain) = config.chains.get_mut("base").unwrap() else {
        panic!()
    };
    assert!(chain.protocols.uniswap_v4_indexer_url.is_none());
    let mut duplicate = chain.wallets[0].clone();
    duplicate.address = WALLET.to_uppercase().replacen("0X", "0x", 1);
    chain.wallets.push(duplicate);
    assert!(
        config
            .validate()
            .unwrap_err()
            .to_string()
            .contains("Duplicate")
    );
    assert!(toml::from_str::<Config>(&format!("[[wallets]]\nlabel='Base'\naddress='{WALLET}'\nchains = [\"base\"]\n\n[chains.base]\n[chains.base.protocols]\nconvex=true")).is_err());
    assert_eq!(
        prices::price_key_for_network(TOKEN, Network::Base),
        format!("base:{TOKEN}")
    );
    assert_eq!(
        prices::price_key_for_network(NATIVE_ETH, Network::Base),
        "coingecko:ethereum"
    );
}

#[tokio::test]
async fn unavailable_v4_indexer_preserves_known_base_balances_and_retries_unknown_nft_claims() {
    let fixture = Fixture::for_network(Network::Base).await;
    fixture
        .state
        .index_unavailable
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("base", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert!(p.incomplete());
    assert_eq!(p.unpriced(), 1);
    assert_eq!(
        p.sources[&format!("base/{WALLET}/Wallet")].positions.len(),
        3
    );
    let unknown = &p.sources[&format!("base/{WALLET}/Uniswap v4")].positions[0];
    assert_eq!(unknown.net_usd, None);
    assert!(unknown.name.contains("1 held NFTs"));
    fixture
        .state
        .index_unavailable
        .store(false, Ordering::SeqCst);
    assert!(
        p.apply_batch("base", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.unpriced(), 0);
    assert!(!p.incomplete());
    assert!(
        p.sources[&format!("base/{WALLET}/Uniswap v4")].positions[0]
            .id
            .ends_with("/9")
    );
}

#[tokio::test]
async fn base_and_ethereum_share_readers_but_not_sources_token_catalogs_or_chart_series() {
    let fixture = Fixture::for_network(Network::Base).await;
    let url = fixture.server.uri();
    let config: Config = toml::from_str(&format!(
        r#"[[wallets]]
label="ETH sample"
address="{WALLET}"
chains = ["ethereum"]


[chains.ethereum]
rpc_url="{url}/eth-rpc"
multicall_batch_size=3
[chains.ethereum.tokens]
registry_url="{url}/tokens"
[chains.ethereum.prices]
api_url="{url}"
[chains.ethereum.protocols]
aave=false
compound_v3=false
morpho=false
uniswap_v3=false
uniswap_v4=false
spark=false
maple=false
fluid=false
pendle=false
curve=false
convex=false
"#
    ))
    .unwrap();
    let ChainSettings::Ethereum(chain) = config.chains["ethereum"].clone() else {
        panic!()
    };
    let ethereum = Ethereum::new(chain, config.tokens).unwrap();
    let base = fixture.adapter(false);
    let (eth, base) = tokio::join!(ethereum.read_sources(300), base.read_sources(300));
    let mut p = Portfolio::default();
    assert!(p.apply_batch("ethereum", eth), "{:?}", p.errors);
    assert!(p.apply_batch("base", base), "{:?}", p.errors);
    assert_eq!(p.total(), amount("10104"));
    p.sample();
    let scope = crypto_portfolio_tui::ui::live_chart::HistoryScope {
        chain: Some("base"),
        wallet: None,
    };
    let legend =
        crypto_portfolio_tui::ui::live_chart::scoped_legend_assets(&p, Decimal::ZERO, 80, scope);
    assert!(legend.iter().all(|asset| asset.key.starts_with("base/")));
    assert_eq!(
        legend.iter().map(|asset| asset.latest_usd).sum::<Decimal>(),
        amount("4106")
    );
    assert_eq!(
        p.sources[&format!("base/{WALLET}/Wallet")]
            .positions
            .iter()
            .find(|p| p.id == TOKEN)
            .unwrap()
            .name,
        "BASE-TOKEN"
    );
    assert_eq!(
        p.sources[&format!("ethereum/{WALLET}/Wallet")]
            .positions
            .iter()
            .find(|p| p.id == TOKEN)
            .unwrap()
            .name,
        "ETH-TOKEN"
    );
}

#[tokio::test]
async fn base_without_a_default_nft_indexer_keeps_held_v4_claims_unpriced_without_explorer_calls() {
    let fixture = Fixture::for_network(Network::Base).await;
    let mut config = fixture.config();
    let ChainSettings::Base(chain) = config.chains.get_mut("base").unwrap() else {
        panic!()
    };
    chain.protocols.uniswap_v4 = true;
    chain.protocols.uniswap_v4_indexer_url = None;
    let adapter =
        crypto_portfolio_tui::chains::base::Base::new(chain.clone(), config.tokens).unwrap();
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("base", adapter.read_sources(300).await),
        "{:?}",
        portfolio.errors
    );
    let claims = &portfolio.sources[&format!("base/{WALLET}/Uniswap v4")].positions;
    assert_eq!(claims.len(), 1);
    assert!(claims[0].net_usd.is_none());
    assert!(claims[0].name.contains("1 held NFTs"));
    assert!(
        portfolio.sources[&format!("base/{WALLET}/Wallet")]
            .positions
            .len()
            >= 3
    );
    assert!(
        fixture
            .server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| !request.url.path().starts_with("/index"))
    );
}

fn multicall_reads(
    request: &wiremock::Request,
) -> Option<Vec<crypto_portfolio_tui::chains::evm::abi::Call3>> {
    use alloy_sol_types::SolCall;
    use crypto_portfolio_tui::chains::evm::abi::Multicall3;
    let body: serde_json::Value = request.body_json().ok()?;
    if body["method"] != "eth_call" {
        return None;
    }
    let data = alloy_primitives::hex::decode(body["params"][0]["data"].as_str()?).ok()?;
    Some(
        Multicall3::aggregate3Call::abi_decode_validate(&data)
            .ok()?
            .calls,
    )
}

#[tokio::test]
async fn base_batches_independent_probes_and_preserves_values_across_chunk_sizes() {
    use alloy_sol_types::SolCall;
    use crypto_portfolio_tui::chains::{
        base::Base,
        evm::protocols::{
            aave::DataProvider, compound::Comet, uniswap::PositionManager,
            uniswap_v4::PositionManagerV4,
        },
    };
    let fixture = Fixture::for_network(Network::Base).await;
    let small = fixture.adapter(true);
    let mut expected = Portfolio::default();
    assert!(expected.apply_batch("base", small.read_sources(300).await));
    let before = fixture.server.received_requests().await.unwrap().len();
    let mut config = fixture.config();
    let ChainSettings::Base(chain) = config.chains.get_mut("base").unwrap() else {
        panic!()
    };
    chain.multicall_batch_size = 150;
    chain.protocols.aave = true;
    chain.protocols.compound_v3 = true;
    chain.protocols.morpho = true;
    chain.protocols.uniswap_v3 = true;
    chain.protocols.uniswap_v4 = true;
    fixture.state.multicall_limit.store(150, Ordering::SeqCst);
    let adapter = Base::new(chain.clone(), config.tokens).unwrap();
    let mut actual = Portfolio::default();
    assert!(
        actual.apply_batch("base", adapter.read_sources(300).await),
        "{:?}",
        actual.errors
    );
    assert_eq!(actual.total(), expected.total());
    assert_eq!(actual.unpriced(), expected.unpriced());
    for (key, source) in &expected.sources {
        let summarize = |source: &crypto_portfolio_tui::model::SourceSnapshot| {
            source
                .positions
                .iter()
                .map(|p| {
                    (
                        p.id.clone(),
                        p.mint.clone(),
                        p.amount,
                        p.assets_usd,
                        p.debt_usd,
                        p.net_usd,
                        p.trust,
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(summarize(&actual.sources[key]), summarize(source), "{key}");
    }
    let requests = fixture.server.received_requests().await.unwrap();
    let batches = requests
        .iter()
        .skip(before)
        .filter_map(multicall_reads)
        .collect::<Vec<_>>();
    let first = &batches[0];
    for selector in [
        Comet::baseTokenCall::SELECTOR,
        PositionManager::factoryCall::SELECTOR,
        PositionManagerV4::poolManagerCall::SELECTOR,
        DataProvider::getAllATokensCall::SELECTOR,
    ] {
        assert!(
            first
                .iter()
                .any(|call| call.callData.starts_with(&selector)),
            "Root probe was sent in a later RPC"
        );
    }
    assert!(batches.iter().all(|calls| calls.len() <= 152));
}

#[tokio::test]
async fn base_prices_start_while_metadata_rpc_is_in_flight() {
    use alloy_sol_types::SolCall;
    use crypto_portfolio_tui::chains::evm::abi::ERC20;
    use std::time::Duration;
    let fixture = Fixture::for_network(Network::Base).await;
    fixture
        .state
        .metadata_delay_ms
        .store(1000, Ordering::SeqCst);
    let adapter = fixture.adapter(false);
    let observe = async {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let requests = fixture.server.received_requests().await.unwrap();
                if requests
                    .iter()
                    .filter_map(multicall_reads)
                    .flatten()
                    .any(|call| call.callData.starts_with(&ERC20::decimalsCall::SELECTOR))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("Metadata request did not start");
        tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                if fixture
                    .server
                    .received_requests()
                    .await
                    .unwrap()
                    .iter()
                    .any(|request| request.url.path().starts_with("/prices/current/"))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("Prices waited for metadata RPC");
    };
    let (batch, ()) = tokio::join!(adapter.read_sources(300), observe);
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("base", batch),
        "{:?}",
        portfolio.errors
    );
    assert_eq!(portfolio.total(), amount("4106"));
}

#[tokio::test]
async fn intermittent_log_timeouts_retry_without_losing_the_snapshot_or_the_discovery_checkpoint() {
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize},
    };
    use wiremock::{
        Mock, Request, ResponseTemplate,
        matchers::{body_partial_json, method},
    };
    let fixture = Fixture::for_network(Network::Base).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let unavailable = Arc::new(AtomicBool::new(false));
    let observed = calls.clone();
    let failed = unavailable.clone();
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method":"eth_getLogs"})))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            assert_eq!(body["params"][0]["address"], deployments::V4_MANAGER);
            let attempt = observed.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 || failed.load(Ordering::SeqCst) {
                ResponseTemplate::new(408)
            } else {
                ResponseTemplate::new(200).set_body_json(json!({"id":1,"result":[]}))
            }
        })
        .with_priority(1)
        .mount(&fixture.server)
        .await;
    let adapter = fixture.adapter(true);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("base", adapter.read_sources(300).await));
    assert!(portfolio.apply_batch("base", adapter.read_sources(359).await));
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let previous = portfolio.sources.clone();
    let value = portfolio.total();
    unavailable.store(true, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("base", adapter.read_sources(390).await));
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    assert_eq!(portfolio.total(), value);
    assert_eq!(portfolio.chains["base"].snapshot_cursor, Some(359));
    for (key, source) in &portfolio.sources {
        assert_eq!(source.fetched_at, previous[key].fetched_at);
        assert_eq!(source.state_cursor, Some(359));
    }
    unavailable.store(false, Ordering::SeqCst);
    assert!(portfolio.apply_batch("base", adapter.read_sources(393).await));
    assert_eq!(calls.load(Ordering::SeqCst), 8);
    let requests = fixture.server.received_requests().await.unwrap();
    let logs: Vec<Value> = requests
        .iter()
        .filter_map(|request| request.body_json().ok())
        .filter(|body: &Value| body["method"] == "eth_getLogs")
        .collect();
    assert_eq!(logs[3]["params"], logs[4]["params"]);
    assert_eq!(logs[3]["params"], logs[5]["params"]);
    for request in &logs[6..] {
        assert_eq!(request["params"][0]["fromBlock"], "0x168"); // 360: last successful block + 1
        assert_eq!(request["params"][0]["toBlock"], "0x189"); // 393
    }
}

#[tokio::test]
async fn http_400_log_limits_recover_and_other_bad_requests_retain_the_last_snapshot() {
    use serde_json::{Value, json};
    use std::sync::{Arc, atomic::AtomicBool};
    use wiremock::{
        Mock, Request, ResponseTemplate,
        matchers::{body_partial_json, method},
    };
    let fixture = Fixture::for_network(Network::Base).await;
    let unavailable = Arc::new(AtomicBool::new(false));
    let failed = unavailable.clone();
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method":"eth_getLogs"})))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let filter = &body["params"][0];
            assert_eq!(filter["address"], deployments::V4_MANAGER);
            if failed.load(Ordering::SeqCst) {
                return ResponseTemplate::new(400).set_body_string("SECRET gateway failure");
            }
            if filter["fromBlock"] != filter["toBlock"] {
                ResponseTemplate::new(400).set_body_json(json!({
                    "jsonrpc":"2.0", "id":1,
                    "error":{"code":35,"message":"ranges over 10000 blocks are not supported on free plan SECRET"}
                }))
            } else {
                ResponseTemplate::new(200).set_body_json(json!({"id":1,"result":[]}))
            }
        })
        .with_priority(1)
        .mount(&fixture.server)
        .await;
    let adapter = fixture.adapter(true);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("base", adapter.read_sources(300).await));
    assert!(portfolio.apply_batch("base", adapter.read_sources(302).await));
    let previous = portfolio.sources.clone();
    let value = portfolio.total();
    unavailable.store(true, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("base", adapter.read_sources(303).await));
    assert_eq!(portfolio.total(), value);
    assert_eq!(portfolio.chains["base"].snapshot_cursor, Some(302));
    assert!(!format!("{:?}", portfolio.errors).contains("SECRET"));
    for (key, source) in &portfolio.sources {
        assert_eq!(source.fetched_at, previous[key].fetched_at);
        assert_eq!(source.state_cursor, Some(302));
    }
    unavailable.store(false, Ordering::SeqCst);
    assert!(portfolio.apply_batch("base", adapter.read_sources(304).await));
    assert_eq!(portfolio.chains["base"].snapshot_cursor, Some(304));
}
