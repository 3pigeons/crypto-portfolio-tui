#[path = "support/evm_network.rs"]
mod fixture;
use crypto_portfolio_tui::{
    chains::{
        evm::{
            abi::{ARBSYS, NATIVE_CURRENCY},
            network::Network,
            prices,
        },
        robinhood::{Robinhood, deployments},
    },
    config::{ChainSettings, Config},
    model::Portfolio,
    tracker::{self, ChainAdapter},
};
use fixture::*;
use rust_decimal::Decimal;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn robinhood_reads_eth_and_chain_scoped_tokens_at_one_block_without_ethereum_services() {
    let fixture = Fixture::for_network(Network::Robinhood).await;
    let adapter = fixture.adapter(false);
    adapter.bootstrap().await;
    assert_eq!(adapter.head().await.unwrap(), 300);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("robinhood", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    // 2 ETH at $2000, 100 USDC and 2 tokens at $3. An injected
    // same-address Ethereum token quote must never price these tokens.
    assert_eq!(p.total(), amount("4106"));
    // The issuer's metadata contains a multiplier of 7.5. The token-address
    // quote is already per token, so it must not be multiplied again.
    let stock = p.sources[&format!("robinhood/{WALLET}/Wallet")]
        .positions
        .iter()
        .find(|p| p.id == TOKEN)
        .unwrap();
    assert_eq!(stock.price_usd, Some(amount("3")));
    let wallet = &p.sources[&format!("robinhood/{WALLET}/Wallet")];
    assert_eq!(wallet.state_cursor, Some(300));
    assert!(
        wallet
            .positions
            .iter()
            .any(|p| p.name == "ETH" && p.net_usd == Some(amount("4000")))
    );
    assert!(wallet.positions.iter().any(|p| p.name == "ROBINHOOD-TOKEN"));
    assert!(!wallet.positions.iter().any(|p| p.name == "ETH-TOKEN"));
    assert!(
        fixture
            .state
            .quotes
            .lock()
            .unwrap()
            .iter()
            .all(|q| q.starts_with("robinhood:") || q == "coingecko:ethereum")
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
        chain: Some("robinhood"),
        wallet: None,
    };
    let legend =
        crypto_portfolio_tui::ui::live_chart::scoped_legend_assets(&p, Decimal::ZERO, 80, scope);
    assert!(
        legend
            .iter()
            .all(|asset| asset.key.starts_with("robinhood/"))
    );
    assert_eq!(
        legend.iter().map(|asset| asset.latest_usd).sum::<Decimal>(),
        amount("4106")
    );
}

#[tokio::test]
async fn robinhood_protocols_use_local_factories_convert_v2_shares_and_price_native_v4_legs_as_eth()
{
    let fixture = Fixture::for_network(Network::Robinhood).await;
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("robinhood", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let morpho = &p.sources[&format!("robinhood/{WALLET}/Morpho Vaults")].positions[0];
    assert_eq!(morpho.net_usd, Some(amount("7")));
    let v4 = &p.sources[&format!("robinhood/{WALLET}/Uniswap v4")].positions[0];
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
    let wallet = &p.sources[&format!("robinhood/{WALLET}/Wallet")];
    assert!(
        !wallet
            .positions
            .iter()
            .any(|p| p.id == ATOKEN || p.id == VAULT)
    );
    assert!(
        p.sources
            .values()
            .all(|s| s.chain == "robinhood" && s.state_cursor == Some(300))
    );
    let targets = fixture.state.targets.lock().unwrap();
    assert!(targets.contains(deployments::MORPHO_V2_FACTORY));
    assert!(targets.contains(deployments::V3_MANAGER));
    assert!(targets.contains(deployments::V4_MANAGER));
}

#[tokio::test]
async fn robinhood_rejects_wrong_chain_block_reorg_and_factory_without_replacing_previous_snapshot()
{
    for failure in 0..5 {
        let fixture = Fixture::for_network(Network::Robinhood).await;
        let adapter = fixture.adapter(true);
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("robinhood", adapter.read_sources(300).await),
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
        assert!(!p.apply_batch("robinhood", adapter.read_sources(301).await));
        assert_eq!(p.total(), previous);
        assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    }
}

#[tokio::test]
async fn missing_robinhood_quote_does_not_use_same_address_ethereum_quote() {
    let fixture = Fixture::for_network(Network::Robinhood).await;
    fixture.state.missing_quote.store(true, Ordering::SeqCst);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("robinhood", fixture.adapter(false).read_sources(300).await));
    assert_eq!(p.total(), amount("4100"));
    assert_eq!(p.unpriced(), 1);
    assert!(p.incomplete());
}

#[tokio::test]
async fn unavailable_robinhood_v4_indexer_reports_custody_and_recovers_without_losing_other_assets()
{
    let fixture = Fixture::for_network(Network::Robinhood).await;
    fixture
        .state
        .index_unavailable
        .store(true, Ordering::SeqCst);
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("robinhood", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert!(p.incomplete());
    assert_eq!(p.unpriced(), 1);
    let unknown = &p.sources[&format!("robinhood/{WALLET}/Uniswap v4")].positions[0];
    assert_eq!(unknown.net_usd, None);
    assert!(unknown.details.contains("canonical Robinhood Chain"));
    assert!(unknown.name.contains("1 held NFTs"));
    fixture
        .state
        .index_unavailable
        .store(false, Ordering::SeqCst);
    assert!(
        p.apply_batch("robinhood", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert!(!p.incomplete());
    assert_eq!(p.unpriced(), 0);
}

#[tokio::test]
async fn robinhood_without_an_indexer_keeps_nft_claims_unpriced_without_making_http_discovery_calls()
 {
    let fixture = Fixture::for_network(Network::Robinhood).await;
    let mut config = fixture.config();
    let ChainSettings::Robinhood(chain) = config.chains.get_mut("robinhood").unwrap() else {
        panic!()
    };
    chain.protocols.uniswap_v4 = true;
    chain.protocols.uniswap_v4_indexer_url = None;
    let adapter = Robinhood::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("robinhood", adapter.read_sources(300).await),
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
fn robinhood_config_defaults_and_validation_are_network_specific() {
    let text = format!(
        "[[wallets]]\nlabel='Robinhood'\naddress='{WALLET}'\nchains = [\"robinhood\"]\n\n[chains.robinhood]\n"
    );
    let mut config: Config = toml::from_str(&text).unwrap();
    config.validate().unwrap();
    let runtime = tracker::adapters(&config).unwrap().remove(0);
    assert_eq!(runtime.id, "robinhood");
    assert_eq!(runtime.refresh_every, 500);
    assert_eq!(runtime.poll_interval.as_millis(), 2000);
    let ChainSettings::Robinhood(chain) = config.chains.get_mut("robinhood").unwrap() else {
        panic!()
    };
    assert_eq!(chain.rpc_url, "https://rpc.mainnet.chain.robinhood.com");
    assert!(chain.protocols.morpho);
    assert!(
        chain
            .tokens
            .registry_url
            .contains("api.robinhood.com/rhj/assets")
    );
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
        "aave",
        "compound_v3",
        "convex",
        "spark",
        "curve",
        "venus",
        "neverland",
    ] {
        assert!(
            toml::from_str::<Config>(&format!(
                "{text}\n[chains.robinhood.protocols]\n{field}=true"
            ))
            .is_err()
        );
    }
    let config: Config = toml::from_str(&format!(
        "{text}\n[chains.robinhood.tokens]\nextra=['{TOKEN}']"
    ))
    .unwrap();
    let ChainSettings::Robinhood(chain) = &config.chains["robinhood"] else {
        panic!()
    };
    assert!(
        chain
            .tokens
            .registry_url
            .contains("api.robinhood.com/rhj/assets")
    );
    assert_eq!(
        prices::price_key_for_network(NATIVE_CURRENCY, Network::Robinhood),
        "coingecko:ethereum"
    );
    assert_eq!(
        prices::price_key_for_network(TOKEN, Network::Robinhood),
        format!("robinhood:{TOKEN}")
    );
}

#[tokio::test]
async fn robinhood_testnet_endpoint_is_rejected_before_any_balances_are_read() {
    use wiremock::{
        Mock, ResponseTemplate,
        matchers::{method, path},
    };
    let fixture = Fixture::for_network(Network::Robinhood).await;
    Mock::given(method("POST"))
        .and(path("/testnet"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "jsonrpc":"2.0", "id":1, "result":"0xb626"
        })))
        .mount(&fixture.server)
        .await;
    let mut config = fixture.config();
    let ChainSettings::Robinhood(chain) = config.chains.get_mut("robinhood").unwrap() else {
        panic!()
    };
    chain.rpc_url = format!("{}/testnet", fixture.server.uri());
    let adapter = Robinhood::new(chain.clone(), config.tokens).unwrap();
    let error = adapter.head().await.unwrap_err().to_string();
    assert!(error.contains("4663") && error.contains("46630"), "{error}");
    assert!(fixture.state.targets.lock().unwrap().is_empty());
}

#[tokio::test]
async fn robinhood_rejects_api_v1_vaults_even_when_the_v2_factory_recognizes_the_contract() {
    use wiremock::{
        Mock, ResponseTemplate,
        matchers::{method, path},
    };
    let fixture = Fixture::for_network(Network::Robinhood).await;
    let adapter = fixture.adapter(true);
    let mut p = Portfolio::default();
    assert!(p.apply_batch("robinhood", adapter.read_sources(300).await));
    let previous = p.total();
    Mock::given(method("POST"))
        .and(path("/morpho"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data":{"userByAddress":{"address":WALLET,"marketPositions":[],
                "vaultPositions":[{"vault":{"address":VAULT,"listed":true}}],
                "vaultV2Positions":[]}}
        })))
        .with_priority(1)
        .mount(&fixture.server)
        .await;
    assert!(!p.apply_batch("robinhood", adapter.read_sources(301).await));
    assert_eq!(p.total(), previous);
    assert!(p.sources.values().all(|s| s.state_cursor == Some(300)));
    assert!(
        p.errors
            .values()
            .any(|error| error.contains("canonical factory"))
    );
}
