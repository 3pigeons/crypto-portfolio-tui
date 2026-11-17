#[path = "support/evm_network.rs"]
mod fixture;
use crypto_portfolio_tui::{
    chains::{
        arbitrum::{Arbitrum, deployments},
        evm::{
            abi::{ARBSYS, NATIVE_CURRENCY},
            network::Network,
            prices,
        },
    },
    config::{ChainSettings, Config},
    model::Portfolio,
    tracker::{self, ChainAdapter},
};
use fixture::*;
use rust_decimal::Decimal;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn arbitrum_reads_eth_and_chain_scoped_tokens_at_one_block_without_ethereum_services() {
    let fixture = Fixture::for_network(Network::Arbitrum).await;
    let adapter = fixture.adapter(false);
    adapter.bootstrap().await;
    assert_eq!(adapter.head().await.unwrap(), 300);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("arbitrum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    // 2 ETH at $2000, 100 USDC and 2 tokens at $3. An injected
    // same-address Ethereum token quote must never price these tokens.
    assert_eq!(p.total(), amount("4106"));
    let wallet = &p.sources[&format!("arbitrum/{WALLET}/Wallet")];
    assert_eq!(wallet.state_cursor, Some(300));
    assert!(
        wallet
            .positions
            .iter()
            .any(|p| p.name == "ETH" && p.net_usd == Some(amount("4000")))
    );
    assert!(wallet.positions.iter().any(|p| p.name == "ARBITRUM-TOKEN"));
    assert!(!wallet.positions.iter().any(|p| p.name == "ETH-TOKEN"));
    assert!(
        fixture
            .state
            .quotes
            .lock()
            .unwrap()
            .iter()
            .all(|q| q.starts_with("arbitrum:") || q == "coingecko:ethereum")
    );
    {
        let targets = fixture.state.targets.lock().unwrap();
        assert!(targets.contains(ARBSYS));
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
        chain: Some("arbitrum"),
        wallet: None,
    };
    let legend =
        crypto_portfolio_tui::ui::live_chart::scoped_legend_assets(&p, Decimal::ZERO, 80, scope);
    assert!(
        legend
            .iter()
            .all(|asset| asset.key.starts_with("arbitrum/"))
    );
    assert_eq!(
        legend.iter().map(|asset| asset.latest_usd).sum::<Decimal>(),
        amount("4106")
    );
}

#[tokio::test]
async fn arbitrum_protocols_use_local_factories_subtract_aave_debt_and_price_native_v4_legs_as_eth()
{
    let fixture = Fixture::for_network(Network::Arbitrum).await;
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("arbitrum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let aave = &p.sources[&format!("arbitrum/{WALLET}/Aave")].positions[0];
    assert_eq!(aave.assets_usd, Some(amount("50")));
    assert_eq!(aave.debt_usd, Some(amount("20")));
    assert_eq!(aave.net_usd, Some(amount("30")));
    let morpho = &p.sources[&format!("arbitrum/{WALLET}/Morpho Vaults")].positions[0];
    assert_eq!(morpho.net_usd, Some(amount("7")));
    let v4 = &p.sources[&format!("arbitrum/{WALLET}/Uniswap v4")].positions[0];
    assert!(v4.net_usd.unwrap() > Decimal::ZERO);
    assert!(v4.name.contains("ETH"));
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
            .all(|leg| leg.symbol == "ETH" && leg.price_usd == Some(amount("2000")))
    );
    let wallet = &p.sources[&format!("arbitrum/{WALLET}/Wallet")];
    assert!(
        !wallet
            .positions
            .iter()
            .any(|p| p.id == ATOKEN || p.id == VAULT)
    );
    assert!(
        p.sources
            .values()
            .all(|s| s.chain == "arbitrum" && s.state_cursor == Some(300))
    );
    let targets = fixture.state.targets.lock().unwrap();
    assert!(targets.contains(deployments::AAVE_MARKETS[0].pool));
    for market in deployments::COMPOUND_MARKETS {
        assert!(targets.contains(market.comet));
    }
    assert!(targets.contains(deployments::MORPHO_V1_FACTORY));
    assert!(targets.contains(deployments::MORPHO_V2_FACTORY));
    assert!(targets.contains(deployments::V3_MANAGER));
    assert!(targets.contains(deployments::V4_MANAGER));
}

#[tokio::test]
async fn arbitrum_rejects_wrong_chain_block_reorg_and_factory_without_replacing_previous_snapshot()
{
    for failure in 0..5 {
        let fixture = Fixture::for_network(Network::Arbitrum).await;
        let adapter = fixture.adapter(true);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("arbitrum", adapter.read_sources(300).await),
            "{:?}",
            p.errors
        );
        let previous = p.total();
        let flag = match failure {
            0 => &fixture.state.wrong_chain,
            1 => &fixture.state.wrong_block,
            2 => &fixture.state.reorg,
            3 => &fixture.state.bad_factory,
            _ => &fixture.state.arb_unavailable,
        };
        flag.store(true, Ordering::SeqCst);
        assert!(!p.apply_batch("arbitrum", adapter.read_sources(301).await));
        assert_eq!(p.total(), previous);
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    }
}

#[tokio::test]
async fn missing_arbitrum_quote_does_not_use_same_address_ethereum_quote() {
    let fixture = Fixture::for_network(Network::Arbitrum).await;
    fixture.state.missing_quote.store(true, Ordering::SeqCst);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("arbitrum", fixture.adapter(false).read_sources(300).await));
    assert_eq!(p.total(), amount("4100"));
    assert_eq!(p.unpriced(), 1);
    assert!(p.incomplete());
}

#[tokio::test]
async fn unavailable_arbitrum_v4_indexer_reports_custody_and_recovers_without_losing_other_assets()
{
    let fixture = Fixture::for_network(Network::Arbitrum).await;
    fixture
        .state
        .index_unavailable
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("arbitrum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert!(p.incomplete());
    assert_eq!(p.unpriced(), 1);
    let unknown = &p.sources[&format!("arbitrum/{WALLET}/Uniswap v4")].positions[0];
    assert_eq!(unknown.net_usd, None);
    assert!(unknown.details.contains("canonical Arbitrum One"));
    assert!(unknown.name.contains("1 held NFTs"));
    fixture
        .state
        .index_unavailable
        .store(false, Ordering::SeqCst);
    assert!(
        p.apply_batch("arbitrum", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert!(!p.incomplete());
    assert_eq!(p.unpriced(), 0);
}

#[tokio::test]
async fn arbitrum_without_an_indexer_keeps_nft_claims_unpriced_without_making_http_discovery_calls()
{
    let fixture = Fixture::for_network(Network::Arbitrum).await;
    let mut config = fixture.config();
    let ChainSettings::Arbitrum(chain) = config.chains.get_mut("arbitrum").unwrap() else {
        panic!()
    };
    chain.protocols.uniswap_v4 = true;
    chain.protocols.uniswap_v4_indexer_url = None;
    let adapter = Arbitrum::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("arbitrum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.total(), amount("4106"));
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
fn arbitrum_config_defaults_and_validation_are_network_specific() {
    let text = format!(
        "[[wallets]]\nlabel='Arbitrum'\naddress='{WALLET}'\nchains = [\"arbitrum\"]\n\n[chains.arbitrum]\n"
    );
    let mut config: Config = toml::from_str(&text).unwrap();
    config.validate().unwrap();
    let runtime = tracker::adapters(&config).unwrap().remove(0);
    assert_eq!(runtime.id, "arbitrum");
    assert_eq!(runtime.refresh_every, 100);
    assert_eq!(runtime.poll_interval.as_millis(), 2000);
    let ChainSettings::Arbitrum(chain) = config.chains.get_mut("arbitrum").unwrap() else {
        panic!()
    };
    assert_eq!(chain.rpc_url, "https://arb1.arbitrum.io/rpc");
    assert!(chain.protocols.aave && chain.protocols.morpho && chain.protocols.compound_v3);
    assert_eq!(
        chain.protocols.compound_markets,
        ["usdc", "usdc.e", "usdt", "weth"]
    );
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
    for field in [
        "venus",
        "pancakeswap_v3",
        "convex",
        "spark",
        "curve",
        "neverland",
        "curvance",
    ] {
        assert!(
            toml::from_str::<Config>(&format!(
                "{text}\n[chains.arbitrum.protocols]\n{field}=true"
            ))
            .is_err()
        );
    }
    let config: Config = toml::from_str(&format!(
        "{text}\n[chains.arbitrum.tokens]\nextra=['{TOKEN}']"
    ))
    .unwrap();
    let ChainSettings::Arbitrum(chain) = &config.chains["arbitrum"] else {
        panic!()
    };
    assert!(chain.tokens.registry_url.contains("tokens.uniswap.org"));
    assert_eq!(
        prices::price_key_for_network(NATIVE_CURRENCY, Network::Arbitrum),
        "coingecko:ethereum"
    );
    assert_eq!(
        prices::price_key_for_network(TOKEN, Network::Arbitrum),
        format!("arbitrum:{TOKEN}")
    );
}

#[tokio::test]
async fn arbitrum_compound_values_collateral_and_subtracts_chain_local_usdc_debt() {
    let fixture = Fixture::for_network(Network::Arbitrum).await;
    fixture.state.compound_active.store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("arbitrum", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let position = &p.sources[&format!("arbitrum/{WALLET}/Compound v3")].positions[0];
    assert_eq!(position.assets_usd, Some(amount("30")));
    assert_eq!(position.debt_usd, Some(amount("20")));
    assert_eq!(position.net_usd, Some(amount("10")));
    assert!(
        position
            .accounts
            .contains(&deployments::COMPOUND_MARKETS[0].base.into())
    );
    fixture
        .state
        .missing_compound_quote
        .store(true, Ordering::SeqCst);
    assert!(
        p.apply_batch("arbitrum", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    let position = &p.sources[&format!("arbitrum/{WALLET}/Compound v3")].positions[0];
    assert_eq!(
        position.net_usd, None,
        "Unpriced debt must never become zero debt"
    );
    assert!(p.incomplete());
}

#[tokio::test]
async fn arbitrum_rejects_nova_and_sepolia_before_reading_wallets() {
    use wiremock::{
        Mock, ResponseTemplate,
        matchers::{method, path},
    };
    for chain_id in [42170u64, 421614] {
        let fixture = Fixture::for_network(Network::Arbitrum).await;
        Mock::given(method("POST"))
            .and(path("/other-chain"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"jsonrpc":"2.0","id":1,"result":format!("0x{chain_id:x}")}),
            ))
            .mount(&fixture.server)
            .await;
        let mut config = fixture.config();
        let ChainSettings::Arbitrum(chain) = config.chains.get_mut("arbitrum").unwrap() else {
            panic!()
        };
        chain.rpc_url = format!("{}/other-chain", fixture.server.uri());
        let adapter = Arbitrum::new(chain.clone(), config.tokens).unwrap();
        let error = adapter.head().await.unwrap_err().to_string();
        assert!(
            error.contains("42161") && error.contains(&chain_id.to_string()),
            "{error}"
        );
        assert!(fixture.state.targets.lock().unwrap().is_empty());
    }
}

#[test]
fn arbitrum_keeps_bridged_usdc_separate_and_rejects_other_networks_compound_markets() {
    let text = format!(
        "[[wallets]]\nlabel='Arbitrum'\naddress='{WALLET}'\nchains = [\"arbitrum\"]\n\n[chains.arbitrum]\n"
    );
    for markets in ["['usdbc']", "['usds']", "['usdc','usdc']"] {
        let config: Config = toml::from_str(&format!(
            "{text}\n[chains.arbitrum.protocols]\ncompound_markets={markets}"
        ))
        .unwrap();
        assert!(config.validate().is_err());
    }
    let markets = deployments::COMPOUND_MARKETS;
    assert_ne!(
        markets.iter().find(|m| m.id == "usdc").unwrap().base,
        markets.iter().find(|m| m.id == "usdc.e").unwrap().base
    );
    assert!(Network::Arbitrum.uses_arbitrum_block_numbers());
    assert!(Network::Robinhood.uses_arbitrum_block_numbers());
    assert!(!Network::Base.uses_arbitrum_block_numbers());
}
