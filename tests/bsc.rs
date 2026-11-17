#[path = "support/evm_network.rs"]
mod fixture;
use alloy_sol_types::SolValue;
use crypto_portfolio_tui::{
    chains::{
        bsc::{Bsc, deployments},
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
async fn configured_morpho_reads_current_claims_and_rejects_invalid_identities_atomically() {
    let fixture = Fixture::for_network(Network::Bsc).await;
    fixture.state.morpho_api_error.store(2, Ordering::SeqCst);
    fixture.state.morpho.store(true, Ordering::SeqCst);
    let mut config = fixture.config();
    let ChainSettings::Bsc(chain) = config.chains.get_mut("bsc").unwrap() else {
        panic!()
    };
    chain.protocols.morpho = true;
    chain
        .protocols
        .morpho_vault_addresses
        .insert(WALLET.into(), vec![VAULT.into()]);
    chain.protocols.morpho_market_ids.insert(
        WALLET.to_uppercase().replacen("0X", "0x", 1),
        vec![format!(
            "{:#x}",
            alloy_primitives::keccak256(morpho_market_params().abi_encode())
        )],
    );
    let reader = Bsc::new(chain.clone(), Default::default()).unwrap();
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("bsc", reader.read_sources(300).await),
        "{:?}",
        portfolio.errors
    );
    let source = &portfolio.sources[&format!("bsc/{WALLET}/Morpho Blue")];
    assert_eq!(source.state_cursor, Some(300));
    let components = &source.positions[0].components;
    assert!(
        components
            .iter()
            .any(|leg| leg.kind == "debt" && leg.amount.abs() == amount("5"))
    );
    assert!(
        components
            .iter()
            .any(|leg| leg.kind == "collateral" && leg.amount == amount("2"))
    );
    assert!(portfolio.incomplete());
    let prior = serde_json::to_value(&portfolio.sources).unwrap();
    let vault = &portfolio.sources[&format!("bsc/{WALLET}/Morpho Vaults")].positions[0];
    assert_eq!(vault.net_usd, Some(amount("7")));
    fixture.state.bad_factory.store(true, Ordering::SeqCst);
    assert!(!portfolio.apply_batch("bsc", reader.read_sources(301).await));
    assert_eq!(serde_json::to_value(&portfolio.sources).unwrap(), prior);
    fixture.state.bad_factory.store(false, Ordering::SeqCst);

    chain
        .protocols
        .morpho_market_ids
        .values_mut()
        .next()
        .unwrap()[0] = format!("0x{}", "aa".repeat(32));
    let reader = Bsc::new(chain.clone(), Default::default()).unwrap();
    assert!(!portfolio.apply_batch("bsc", reader.read_sources(301).await));
    assert_eq!(serde_json::to_value(&portfolio.sources).unwrap(), prior);
}

#[tokio::test]
async fn unsupported_morpho_indexing_is_unknown_coverage_and_cannot_discard_learned_claims() {
    let fixture = Fixture::for_network(Network::Bsc).await;
    fixture.state.morpho_api_error.store(1, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("bsc", adapter.read_sources(300).await),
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
    assert!(p.apply_batch("bsc", adapter.read_sources(301).await));
    assert_eq!(
        p.sources[&format!("bsc/{WALLET}/Morpho Vaults")].positions[0].net_usd,
        Some(amount("7"))
    );
    let previous = serde_json::to_value(&p.sources).unwrap();
    for error in [1, 2] {
        fixture
            .state
            .morpho_api_error
            .store(error, Ordering::SeqCst);
        assert!(!p.apply_batch("bsc", adapter.read_sources(302).await));
        assert_eq!(serde_json::to_value(&p.sources).unwrap(), previous);
    }
    let fresh = fixture.adapter(true);
    fixture.state.morpho_api_error.store(2, Ordering::SeqCst);
    assert!(!Portfolio::default().apply_batch("bsc", fresh.read_sources(300).await));
}

#[tokio::test]
async fn bsc_reads_mon_and_chain_scoped_tokens_at_one_block_without_ethereum_services() {
    let fixture = Fixture::for_network(Network::Bsc).await;
    let adapter = fixture.adapter(false);
    adapter.bootstrap().await;
    assert_eq!(adapter.head().await.unwrap(), 300);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("bsc", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    // 2 BNB at $500, 100 USDC and 2 tokens at $3. An injected ETH quote
    // and same-address Ethereum token quote must never price these holdings.
    assert_eq!(p.total(), amount("1106"));
    let wallet = &p.sources[&format!("bsc/{WALLET}/Wallet")];
    assert_eq!(wallet.state_cursor, Some(300));
    assert!(
        wallet
            .positions
            .iter()
            .any(|p| p.name == "BNB" && p.net_usd == Some(amount("1000")))
    );
    assert!(wallet.positions.iter().any(|p| p.name == "BSC-TOKEN"));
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
            .all(|q| q.starts_with("bsc:") || q == "coingecko:binancecoin")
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
        chain: Some("bsc"),
        wallet: None,
    };
    let legend =
        crypto_portfolio_tui::ui::live_chart::scoped_legend_assets(&p, Decimal::ZERO, 80, scope);
    assert!(legend.iter().all(|asset| asset.key.starts_with("bsc/")));
    assert_eq!(
        legend.iter().map(|asset| asset.latest_usd).sum::<Decimal>(),
        amount("1106")
    );
}

#[tokio::test]
async fn bsc_protocols_use_local_factories_subtract_aave_debt_and_price_native_v4_legs_as_bnb() {
    let fixture = Fixture::for_network(Network::Bsc).await;
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("bsc", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let aave = &p.sources[&format!("bsc/{WALLET}/Aave")].positions[0];
    assert_eq!(aave.assets_usd, Some(amount("50")));
    assert_eq!(aave.debt_usd, Some(amount("20")));
    assert_eq!(aave.net_usd, Some(amount("30")));
    let morpho = &p.sources[&format!("bsc/{WALLET}/Morpho Vaults")].positions[0];
    assert_eq!(morpho.net_usd, Some(amount("7")));
    let v4 = &p.sources[&format!("bsc/{WALLET}/Uniswap v4")].positions[0];
    assert!(v4.net_usd.unwrap() > Decimal::ZERO);
    assert!(v4.name.contains("BNB"));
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
            .all(|leg| leg.symbol == "BNB" && leg.price_usd == Some(amount("500")))
    );
    let wallet = &p.sources[&format!("bsc/{WALLET}/Wallet")];
    assert!(
        !wallet
            .positions
            .iter()
            .any(|p| p.id == ATOKEN || p.id == VAULT)
    );
    assert!(
        p.sources
            .values()
            .all(|s| s.chain == "bsc" && s.state_cursor == Some(300))
    );
    let targets = fixture.state.targets.lock().unwrap();
    assert!(targets.contains(deployments::AAVE_MARKETS[0].pool));
    assert!(targets.contains(deployments::MORPHO_V1_FACTORY));
    assert!(!targets.contains("0x29955201601630f686beaf47b0b03be7b86d160f"));
    assert!(targets.contains(deployments::V3_MANAGER));
    assert!(targets.contains(deployments::V4_MANAGER));
}

#[tokio::test]
async fn bsc_rejects_wrong_chain_block_reorg_and_factory_without_replacing_previous_snapshot() {
    for failure in 0..4 {
        let fixture = Fixture::for_network(Network::Bsc).await;
        let adapter = fixture.adapter(true);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("bsc", adapter.read_sources(300).await),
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
        assert!(!p.apply_batch("bsc", adapter.read_sources(301).await));
        assert_eq!(p.total(), previous);
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    }
}

#[tokio::test]
async fn missing_bsc_quote_does_not_use_same_address_ethereum_quote() {
    let fixture = Fixture::for_network(Network::Bsc).await;
    fixture.state.missing_quote.store(true, Ordering::SeqCst);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("bsc", fixture.adapter(false).read_sources(300).await));
    assert_eq!(p.total(), amount("1100"));
    assert_eq!(p.unpriced(), 1);
    assert!(p.incomplete());
}

#[tokio::test]
async fn unavailable_bsc_v4_indexer_reports_custody_and_recovers_without_losing_other_assets() {
    let fixture = Fixture::for_network(Network::Bsc).await;
    fixture
        .state
        .index_unavailable
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("bsc", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert!(p.incomplete());
    assert_eq!(p.unpriced(), 1);
    let unknown = &p.sources[&format!("bsc/{WALLET}/Uniswap v4")].positions[0];
    assert_eq!(unknown.net_usd, None);
    assert!(unknown.details.contains("canonical BNB Smart Chain"));
    assert!(unknown.name.contains("1 held NFTs"));
    fixture
        .state
        .index_unavailable
        .store(false, Ordering::SeqCst);
    assert!(
        p.apply_batch("bsc", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert!(!p.incomplete());
    assert_eq!(p.unpriced(), 0);
}

#[tokio::test]
async fn bsc_without_an_indexer_keeps_nft_claims_unpriced_without_making_http_discovery_calls() {
    let fixture = Fixture::for_network(Network::Bsc).await;
    let mut config = fixture.config();
    let ChainSettings::Bsc(chain) = config.chains.get_mut("bsc").unwrap() else {
        panic!()
    };
    chain.protocols.uniswap_v4 = true;
    chain.protocols.uniswap_v4_indexer_url = None;
    let adapter = Bsc::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("bsc", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), amount("1106"));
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
fn bsc_config_defaults_and_validation_are_network_specific() {
    let text = format!(
        "[[wallets]]\nlabel='Bsc'\naddress='{WALLET}'\nchains = [\"bsc\"]\n\n[chains.bsc]\n"
    );
    let mut config: Config = toml::from_str(&text).unwrap();
    config.validate().unwrap();
    let runtime = tracker::adapters(&config).unwrap().remove(0);
    assert_eq!(runtime.id, "bsc");
    assert_eq!(runtime.refresh_every, 100);
    assert_eq!(runtime.poll_interval.as_millis(), 2000);
    let ChainSettings::Bsc(chain) = config.chains.get_mut("bsc").unwrap() else {
        panic!()
    };
    assert_eq!(chain.rpc_url, "https://bsc-rpc.publicnode.com");
    assert!(
        !chain.protocols.morpho,
        "BSC is not indexed by the default Morpho API"
    );
    assert!(chain.protocols.venus && chain.protocols.pancakeswap_v3);
    assert!(chain.tokens.registry_url.contains("tokens.uniswap.org"));
    assert_eq!(chain.protocols.uniswap_v4_indexer_url, None);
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
            toml::from_str::<Config>(&format!("{text}\n[chains.bsc.protocols]\n{field}=true"))
                .is_err()
        );
    }
    let config: Config =
        toml::from_str(&format!("{text}\n[chains.bsc.tokens]\nextra=['{TOKEN}']")).unwrap();
    let ChainSettings::Bsc(chain) = &config.chains["bsc"] else {
        panic!()
    };
    assert!(chain.tokens.registry_url.contains("tokens.uniswap.org"));
    assert_eq!(
        prices::price_key_for_network(NATIVE_CURRENCY, Network::Bsc),
        "coingecko:binancecoin"
    );
    assert_eq!(
        prices::price_key_for_network(TOKEN, Network::Bsc),
        format!("bsc:{TOKEN}")
    );
}
