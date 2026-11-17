#[path = "support/evm_network.rs"]
mod fixture;
use crypto_portfolio_tui::{
    chains::{
        evm::{abi::NATIVE_CURRENCY, network::Network, prices},
        monad::{Monad, deployments},
    },
    config::{ChainSettings, Config},
    model::Portfolio,
    tracker::{self, ChainAdapter},
};
use fixture::*;
use rust_decimal::Decimal;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn recurring_monad_query_logs_are_preferred_and_failed_pages_cannot_advance_the_snapshot() {
    let fixture = Fixture::for_network(Network::Monad).await;
    let adapter = fixture.adapter(true);
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("monad", adapter.read_sources(300).await));
    assert!(portfolio.apply_batch("monad", adapter.read_sources(301).await));
    let previous = portfolio.total();
    fixture.state.bad_query_logs.store(true, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("monad", adapter.read_sources(302).await));
    assert_eq!(portfolio.total(), previous);
    assert!(
        portfolio
            .sources
            .values()
            .all(|source| source.state_cursor == Some(301))
    );
    fixture.state.bad_query_logs.store(false, Ordering::SeqCst);
    assert!(portfolio.apply_batch("monad", adapter.read_sources(303).await));
    let requests = fixture.server.received_requests().await.unwrap();
    let bodies = requests
        .iter()
        .filter_map(|request| request.body_json::<serde_json::Value>().ok())
        .collect::<Vec<_>>();
    assert!(!bodies.iter().any(|body| body["method"] == "eth_getLogs"));
    let queries = bodies
        .iter()
        .filter(|body| body["method"] == "eth_queryLogs")
        .collect::<Vec<_>>();
    assert_eq!(queries.len(), 5);
    // The failed block 302 remains in the next query range.
    assert_eq!(queries.last().unwrap()["params"][0]["fromBlock"], "0x12e");
    assert_eq!(queries.last().unwrap()["params"][0]["toBlock"], "0x12f");
}

#[tokio::test]
async fn monad_reads_mon_and_chain_scoped_tokens_at_one_block_without_ethereum_services() {
    let fixture = Fixture::for_network(Network::Monad).await;
    let adapter = fixture.adapter(false);
    adapter.bootstrap().await;
    assert_eq!(adapter.head().await.unwrap(), 300);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("monad", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    // 2 MON at $0.02, 100 USDC and 2 tokens at $3. An injected ETH quote
    // and same-address Ethereum token quote must never price these holdings.
    assert_eq!(p.total(), amount("106.04"));
    let wallet = &p.sources[&format!("monad/{WALLET}/Wallet")];
    assert_eq!(wallet.state_cursor, Some(300));
    assert!(
        wallet
            .positions
            .iter()
            .any(|p| p.name == "MON" && p.net_usd == Some(amount("0.04")))
    );
    assert!(wallet.positions.iter().any(|p| p.name == "MONAD-TOKEN"));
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
            .all(|q| q.starts_with("monad:") || q == "coingecko:monad")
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
        chain: Some("monad"),
        wallet: None,
    };
    let legend =
        crypto_portfolio_tui::ui::live_chart::scoped_legend_assets(&p, Decimal::ZERO, 80, scope);
    assert!(legend.iter().all(|asset| asset.key.starts_with("monad/")));
    assert_eq!(
        legend.iter().map(|asset| asset.latest_usd).sum::<Decimal>(),
        amount("106.04")
    );
}

#[tokio::test]
async fn monad_protocols_use_local_factories_subtract_aave_debt_and_price_native_v4_legs_as_mon() {
    let fixture = Fixture::for_network(Network::Monad).await;
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("monad", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let aave = &p.sources[&format!("monad/{WALLET}/Aave")].positions[0];
    assert_eq!(aave.assets_usd, Some(amount("50")));
    assert_eq!(aave.debt_usd, Some(amount("20")));
    assert_eq!(aave.net_usd, Some(amount("30")));
    let morpho = &p.sources[&format!("monad/{WALLET}/Morpho Vaults")].positions[0];
    assert_eq!(morpho.net_usd, Some(amount("7")));
    let v4 = &p.sources[&format!("monad/{WALLET}/Uniswap v4")].positions[0];
    assert!(v4.net_usd.unwrap() > Decimal::ZERO);
    assert!(v4.name.contains("MON"));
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
            .all(|leg| leg.symbol == "MON" && leg.price_usd == Some(amount("0.02")))
    );
    let wallet = &p.sources[&format!("monad/{WALLET}/Wallet")];
    assert!(
        !wallet
            .positions
            .iter()
            .any(|p| p.id == ATOKEN || p.id == VAULT)
    );
    assert!(
        p.sources
            .values()
            .all(|s| s.chain == "monad" && s.state_cursor == Some(300))
    );
    let targets = fixture.state.targets.lock().unwrap();
    assert!(targets.contains(deployments::AAVE_MARKETS[0].pool));
    assert!(targets.contains(deployments::MORPHO_V1_FACTORY));
    assert!(targets.contains(deployments::MORPHO_V2_FACTORY));
    assert!(targets.contains(deployments::V3_MANAGER));
    assert!(targets.contains(deployments::V4_MANAGER));
}

#[tokio::test]
async fn monad_rejects_wrong_chain_block_reorg_and_factory_without_replacing_previous_snapshot() {
    for failure in 0..4 {
        let fixture = Fixture::for_network(Network::Monad).await;
        let adapter = fixture.adapter(true);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("monad", adapter.read_sources(300).await),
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
        assert!(!p.apply_batch("monad", adapter.read_sources(301).await));
        assert_eq!(p.total(), previous);
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    }
}

#[tokio::test]
async fn missing_monad_quote_does_not_use_same_address_ethereum_quote() {
    let fixture = Fixture::for_network(Network::Monad).await;
    fixture.state.missing_quote.store(true, Ordering::SeqCst);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("monad", fixture.adapter(false).read_sources(300).await));
    assert_eq!(p.total(), amount("100.04"));
    assert_eq!(p.unpriced(), 1);
    assert!(p.incomplete());
}

#[tokio::test]
async fn unavailable_monad_v4_indexer_reports_custody_and_recovers_without_losing_other_assets() {
    let fixture = Fixture::for_network(Network::Monad).await;
    fixture
        .state
        .index_unavailable
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("monad", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert!(p.incomplete());
    assert_eq!(p.unpriced(), 1);
    let unknown = &p.sources[&format!("monad/{WALLET}/Uniswap v4")].positions[0];
    assert_eq!(unknown.net_usd, None);
    assert!(unknown.details.contains("canonical Monad"));
    assert!(unknown.name.contains("1 held NFTs"));
    fixture
        .state
        .index_unavailable
        .store(false, Ordering::SeqCst);
    assert!(
        p.apply_batch("monad", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert!(!p.incomplete());
    assert_eq!(p.unpriced(), 0);
}

#[tokio::test]
async fn monad_without_an_indexer_keeps_nft_claims_unpriced_without_making_http_discovery_calls() {
    let fixture = Fixture::for_network(Network::Monad).await;
    let mut config = fixture.config();
    let ChainSettings::Monad(chain) = config.chains.get_mut("monad").unwrap() else {
        panic!()
    };
    chain.protocols.uniswap_v4 = true;
    chain.protocols.uniswap_v4_indexer_url = None;
    let adapter = Monad::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("monad", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), amount("106.04"));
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
fn monad_config_defaults_and_validation_are_network_specific() {
    let text = format!(
        "[[wallets]]\nlabel='Monad'\naddress='{WALLET}'\nchains = [\"monad\"]\n\n[chains.monad]\n"
    );
    let mut config: Config = toml::from_str(&text).unwrap();
    config.validate().unwrap();
    let runtime = tracker::adapters(&config).unwrap().remove(0);
    assert_eq!(runtime.id, "monad");
    assert_eq!(runtime.refresh_every, 100);
    assert_eq!(runtime.poll_interval.as_millis(), 2000);
    let ChainSettings::Monad(chain) = config.chains.get_mut("monad").unwrap() else {
        panic!()
    };
    assert_eq!(chain.rpc_url, "https://rpc2.monad.xyz");
    assert!(
        chain
            .tokens
            .registry_url
            .contains("monad-crypto/token-list")
    );
    assert_eq!(chain.protocols.uniswap_v4_indexer_url, None);
    assert!(chain.protocols.staking);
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
    for field in ["compound_v3", "convex", "spark", "curve"] {
        assert!(
            toml::from_str::<Config>(&format!("{text}\n[chains.monad.protocols]\n{field}=true"))
                .is_err()
        );
    }
    let config: Config =
        toml::from_str(&format!("{text}\n[chains.monad.tokens]\nextra=['{TOKEN}']")).unwrap();
    let ChainSettings::Monad(chain) = &config.chains["monad"] else {
        panic!()
    };
    assert!(
        chain
            .tokens
            .registry_url
            .contains("monad-crypto/token-list")
    );
    assert_eq!(
        prices::price_key_for_network(NATIVE_CURRENCY, Network::Monad),
        "coingecko:monad"
    );
    assert_eq!(
        prices::price_key_for_network(TOKEN, Network::Monad),
        format!("monad:{TOKEN}")
    );
}
