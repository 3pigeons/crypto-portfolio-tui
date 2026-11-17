#[path = "support/evm_network.rs"]
mod fixture;
use crypto_portfolio_tui::{
    chains::{
        avalanche::{Avalanche, deployments},
        evm::{abi::NATIVE_CURRENCY, network::Network, prices},
    },
    config::{ChainSettings, Config},
    model::Portfolio,
    tracker::{self, ChainAdapter},
};
use fixture::*;
use rust_decimal::Decimal;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn avalanche_reads_avax_and_chain_scoped_tokens_at_one_block_without_ethereum_services() {
    let fixture = Fixture::for_network(Network::Avalanche).await;
    let adapter = fixture.adapter(false);
    adapter.bootstrap().await;
    assert_eq!(adapter.head().await.unwrap(), 300);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("avalanche", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    // 2 AVAX at $10, 100 USDC and 2 tokens at $3. An injected ETH quote
    // and same-address Ethereum token quote must never price these holdings.
    assert_eq!(p.total(), amount("126"));
    let wallet = &p.sources[&format!("avalanche/{WALLET}/Wallet")];
    assert_eq!(wallet.state_cursor, Some(300));
    assert!(
        wallet
            .positions
            .iter()
            .any(|p| p.name == "AVAX" && p.net_usd == Some(amount("20")))
    );
    assert!(wallet.positions.iter().any(|p| p.name == "AVALANCHE-TOKEN"));
    assert!(
        !wallet
            .positions
            .iter()
            .any(|p| p.name == "ETH" || p.name == "ETH-TOKEN")
    );
    assert!(
        fixture
            .state
            .quotes
            .lock()
            .unwrap()
            .iter()
            .all(|q| q.starts_with("avax:") || q == "coingecko:avalanche-2")
    );
    {
        let targets = fixture.state.targets.lock().unwrap();
        assert!(!targets.contains(ETH_ONLY));
        assert!(!targets.contains("0x0000000000000000000000000000000000000000"));
    }
    let requests = fixture.server.received_requests().await.unwrap();
    // Bootstrap registry + chain check is once per adapter, not per refresh.
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.url.path() == "/tokens")
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|r| r
                .body_json::<serde_json::Value>()
                .ok()
                .is_some_and(|v| v["method"] == "eth_chainId"))
            .count(),
        1
    );
    assert!(requests.iter().all(|r| r.url.path() == "/tokens"
        || r.url.path() == "/rpc"
        || r.url.path().starts_with("/prices/current/")));
    p.sample();
    let scope = crypto_portfolio_tui::ui::live_chart::HistoryScope {
        chain: Some("avalanche"),
        wallet: None,
    };
    let legend =
        crypto_portfolio_tui::ui::live_chart::scoped_legend_assets(&p, Decimal::ZERO, 80, scope);
    assert!(
        legend
            .iter()
            .all(|asset| asset.key.starts_with("avalanche/"))
    );
    assert_eq!(
        legend.iter().map(|asset| asset.latest_usd).sum::<Decimal>(),
        amount("126")
    );
}

#[tokio::test]
async fn avalanche_protocols_use_local_factories_subtract_aave_debt_and_price_native_v4_legs_as_avax()
 {
    let fixture = Fixture::for_network(Network::Avalanche).await;
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("avalanche", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let aave = &p.sources[&format!("avalanche/{WALLET}/Aave")].positions[0];
    assert_eq!(aave.assets_usd, Some(amount("50")));
    assert_eq!(aave.debt_usd, Some(amount("20")));
    assert_eq!(aave.net_usd, Some(amount("30")));
    let lending = &p.sources[&format!("avalanche/{WALLET}/Aave")].positions;
    assert_eq!(lending.len(), 2);
    assert!(lending.iter().any(|p| p.name.contains("V3 Avalanche")));
    assert!(lending.iter().any(|p| p.name.contains("V2 Avalanche")));
    assert!(lending.iter().all(|p| p.assets_usd == Some(amount("50"))
        && p.debt_usd == Some(amount("20"))
        && p.net_usd == Some(amount("30"))));
    let v4 = &p.sources[&format!("avalanche/{WALLET}/Uniswap v4")].positions[0];
    assert!(v4.net_usd.unwrap() > Decimal::ZERO);
    assert!(v4.name.contains("AVAX"));
    assert!(v4.accounts.contains(&deployments::V4_MANAGER.into()));
    let native = v4
        .components
        .iter()
        .filter(|leg| leg.mint == NATIVE_CURRENCY)
        .collect::<Vec<_>>();
    assert!(!native.is_empty());
    assert!(
        native
            .iter()
            .all(|leg| leg.symbol == "AVAX" && leg.price_usd == Some(amount("10")))
    );
    let wallet = &p.sources[&format!("avalanche/{WALLET}/Wallet")];
    assert!(
        !wallet
            .positions
            .iter()
            .any(|p| p.id == ATOKEN || p.id == VAULT)
    );
    assert!(
        p.sources
            .values()
            .all(|s| s.chain == "avalanche" && s.state_cursor == Some(300))
    );
    let targets = fixture.state.targets.lock().unwrap();
    assert!(targets.contains(deployments::AAVE_MARKETS[0].pool));
    assert!(targets.contains(deployments::AAVE_MARKETS[1].pool));
    assert!(!targets.contains("0x0000000000000000000000000000000000000064"));
    assert!(!targets.contains("0xbbbbbbbbbb9cc5e90e3b3af64bdaf62c37eeffcb"));
    assert!(targets.contains(deployments::V3_MANAGER));
    assert!(targets.contains(deployments::V4_MANAGER));
}

#[tokio::test]
async fn avalanche_rejects_wrong_chain_block_reorg_and_factory_without_replacing_previous_snapshot()
{
    for failure in 0..4 {
        let fixture = Fixture::for_network(Network::Avalanche).await;
        let adapter = fixture.adapter(true);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("avalanche", adapter.read_sources(300).await),
            "{:?}",
            p.errors
        );
        let previous = p.total();
        let flag = match failure {
            0 => &fixture.state.wrong_chain,
            1 => &fixture.state.wrong_block,
            2 => &fixture.state.reorg,
            _ => &fixture.state.bad_factory,
        };
        flag.store(true, Ordering::SeqCst);
        assert!(!p.apply_batch("avalanche", adapter.read_sources(301).await));
        assert_eq!(p.total(), previous);
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    }
}

#[tokio::test]
async fn missing_avalanche_quote_does_not_use_same_address_ethereum_quote() {
    let fixture = Fixture::for_network(Network::Avalanche).await;
    fixture.state.missing_quote.store(true, Ordering::SeqCst);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("avalanche", fixture.adapter(false).read_sources(300).await));
    assert_eq!(p.total(), amount("120"));
    assert_eq!(p.unpriced(), 1);
    assert!(p.incomplete());
}

#[tokio::test]
async fn unavailable_avalanche_v4_indexer_reports_custody_and_recovers_without_losing_other_assets()
{
    let fixture = Fixture::for_network(Network::Avalanche).await;
    fixture
        .state
        .index_unavailable
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("avalanche", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert!(p.incomplete());
    assert_eq!(p.unpriced(), 1);
    let unknown = &p.sources[&format!("avalanche/{WALLET}/Uniswap v4")].positions[0];
    assert_eq!(unknown.net_usd, None);
    assert!(unknown.details.contains("canonical Avalanche C-Chain"));
    assert!(unknown.name.contains("1 held NFTs"));
    fixture
        .state
        .index_unavailable
        .store(false, Ordering::SeqCst);
    assert!(
        p.apply_batch("avalanche", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert!(!p.incomplete());
    assert_eq!(p.unpriced(), 0);
}

#[tokio::test]
async fn avalanche_without_an_indexer_keeps_nft_claims_unpriced_without_making_http_discovery_calls()
 {
    let fixture = Fixture::for_network(Network::Avalanche).await;
    let mut config = fixture.config();
    let ChainSettings::Avalanche(chain) = config.chains.get_mut("avalanche").unwrap() else {
        panic!()
    };
    chain.protocols.uniswap_v4 = true;
    chain.protocols.uniswap_v4_indexer_url = None;
    let adapter = Avalanche::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("avalanche", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), amount("126"));
    assert_eq!(p.unpriced(), 1);
    assert!(
        fixture
            .server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| !r.url.path().starts_with("/index"))
    );
}

#[test]
fn avalanche_config_defaults_and_validation_are_network_specific() {
    let text = format!(
        "[[wallets]]\nlabel='Avalanche'\naddress='{WALLET}'\nchains = [\"avalanche\"]\n\n[chains.avalanche]\n"
    );
    let mut config: Config = toml::from_str(&text).unwrap();
    config.validate().unwrap();
    let runtime = tracker::adapters(&config).unwrap().remove(0);
    assert_eq!(runtime.id, "avalanche");
    assert_eq!(runtime.refresh_every, 100);
    assert_eq!(runtime.poll_interval.as_millis(), 2000);
    let ChainSettings::Avalanche(chain) = config.chains.get_mut("avalanche").unwrap() else {
        panic!()
    };
    assert_eq!(chain.rpc_url, "https://api.avax.network/ext/bc/C/rpc");
    assert!(chain.protocols.aave);
    assert_eq!(chain.protocols.aave_markets, ["v3-core", "v2-core"]);
    assert!(chain.tokens.registry_url.contains("tokens.uniswap.org"));
    assert_eq!(
        chain.protocols.uniswap_v4_indexer_url.as_deref(),
        Some("https://api.routescan.io/v2/network/mainnet/evm/43114")
    );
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
    for field in [
        "compound_v3",
        "morpho",
        "convex",
        "spark",
        "curve",
        "venus",
        "neverland",
        "curvance",
    ] {
        assert!(
            toml::from_str::<Config>(&format!(
                "{text}\n[chains.avalanche.protocols]\n{field}=true"
            ))
            .is_err()
        );
    }
    let config: Config = toml::from_str(&format!(
        "{text}\n[chains.avalanche.tokens]\nextra=['{TOKEN}']"
    ))
    .unwrap();
    let ChainSettings::Avalanche(chain) = &config.chains["avalanche"] else {
        panic!()
    };
    assert!(chain.tokens.registry_url.contains("tokens.uniswap.org"));
    assert_eq!(
        prices::price_key_for_network(NATIVE_CURRENCY, Network::Avalanche),
        "coingecko:avalanche-2"
    );
    assert_eq!(
        prices::price_key_for_network(TOKEN, Network::Avalanche),
        format!("avax:{TOKEN}")
    );
}

#[tokio::test]
async fn avalanche_splits_recurring_logs_into_the_public_rpcs_100_block_ranges() {
    let fixture = Fixture::for_network(Network::Avalanche).await;
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("avalanche", adapter.read_sources(300).await));
    assert!(
        p.apply_batch("avalanche", adapter.read_sources(450).await),
        "{:?}",
        p.errors
    );
    let logs = fixture
        .server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter_map(|r| {
            let body = r.body_json::<serde_json::Value>().ok()?;
            (body["method"] == "eth_getLogs").then_some(body)
        })
        .collect::<Vec<_>>();
    assert_eq!(logs.len(), 4); // two wallet-topic queries × two ranges
    for body in logs {
        let range = &body["params"][0];
        let from = u64::from_str_radix(
            range["fromBlock"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
            16,
        )
        .unwrap();
        let to = u64::from_str_radix(
            range["toBlock"].as_str().unwrap().trim_start_matches("0x"),
            16,
        )
        .unwrap();
        assert!(to >= from && to - from < 100, "oversized log range {body}");
    }
    assert!(
        p.sources
            .values()
            .all(|source| source.state_cursor == Some(450))
    );
}

#[tokio::test]
async fn missing_native_avax_quote_cannot_be_replaced_by_the_injected_eth_quote() {
    use wiremock::{
        Mock, ResponseTemplate,
        matchers::{method, path_regex},
    };
    let fixture = Fixture::for_network(Network::Avalanche).await;
    let now = jiff::Timestamp::now().as_second();
    Mock::given(method("GET"))
        .and(path_regex("^/prices/current/"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"coins":{
                format!("avax:{TOKEN}"):{"price":3,"decimals":18,"timestamp":now,"confidence":0.99},
                format!("avax:{USDC}"):{"price":1,"decimals":6,"timestamp":now,"confidence":0.99},
                "coingecko:ethereum":{"price":2000,"decimals":18,"timestamp":now,"confidence":0.99}
            }})),
        )
        .with_priority(1)
        .mount(&fixture.server)
        .await;
    let mut p = Portfolio::default();
    assert!(p.apply_batch("avalanche", fixture.adapter(false).read_sources(300).await));
    assert_eq!(p.total(), amount("106"));
    assert_eq!(p.unpriced(), 1);
    let native = p
        .sources
        .values()
        .flat_map(|s| &s.positions)
        .find(|p| p.id == NATIVE_CURRENCY)
        .unwrap();
    assert_eq!(native.price_usd, None);
    assert_eq!(native.name, "AVAX");
}

#[tokio::test]
async fn avalanche_rejects_fuji_before_reading_wallets() {
    use wiremock::{
        Mock, ResponseTemplate,
        matchers::{method, path},
    };
    let fixture = Fixture::for_network(Network::Avalanche).await;
    Mock::given(method("POST"))
        .and(path("/fuji"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"jsonrpc":"2.0","id":1,"result":"0xa869"})),
        )
        .mount(&fixture.server)
        .await;
    let mut config = fixture.config();
    let ChainSettings::Avalanche(chain) = config.chains.get_mut("avalanche").unwrap() else {
        panic!()
    };
    chain.rpc_url = format!("{}/fuji", fixture.server.uri());
    let adapter = Avalanche::new(chain.clone(), config.tokens).unwrap();
    let error = adapter.head().await.unwrap_err().to_string();
    assert!(
        error.contains("43114") && error.contains("43113"),
        "{error}"
    );
    assert!(fixture.state.targets.lock().unwrap().is_empty());
}

#[tokio::test]
async fn avalanche_can_select_legacy_v2_and_has_no_inherited_morpho_or_compound_deployments() {
    let fixture = Fixture::for_network(Network::Avalanche).await;
    let mut config = fixture.config();
    let ChainSettings::Avalanche(chain) = config.chains.get_mut("avalanche").unwrap() else {
        panic!()
    };
    chain.protocols.aave = true;
    chain.protocols.aave_markets = vec!["v2-core".into()];
    let adapter = Avalanche::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("avalanche", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let aave = &p.sources[&format!("avalanche/{WALLET}/Aave")].positions;
    assert_eq!(aave.len(), 1);
    assert!(aave[0].name.contains("V2 Avalanche"));
    assert!(Network::Avalanche.morpho_core().is_none());
    assert!(Network::Avalanche.morpho_v1().is_none());
    assert!(Network::Avalanche.morpho_v2().is_none());
    assert!(Network::Avalanche.compound_markets().is_empty());
    assert!(!Network::Avalanche.uses_arbitrum_block_numbers());
    let text = format!(
        "[[wallets]]\nlabel='Avalanche'\naddress='{WALLET}'\nchains = [\"avalanche\"]\n\n[chains.avalanche]\n[chains.avalanche.protocols]\naave_markets=['v3-lido']"
    );
    let config: Config = toml::from_str(&text).unwrap();
    assert!(config.validate().is_err());
}
