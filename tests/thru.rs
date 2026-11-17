#[path = "support/thru.rs"]
mod fixture;
use crypto_portfolio_tui::{
    chains::thru::{
        Thru,
        addresses::{self, NATIVE_THRU},
    },
    config::{ChainSettings, Config},
    model::{Portfolio, TokenTrust},
    tracker::{self, ChainAdapter},
};
use fixture::*;
use rust_decimal::Decimal;
use std::sync::atomic::Ordering;
fn amount(value: &str) -> Decimal {
    value.parse().unwrap()
}

#[tokio::test]
async fn reset_betanet_defaults_publish_wallets_without_requesting_vanished_markets() {
    let fixture = Fixture::new().await;
    let mut config = fixture.config();
    let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
        panic!()
    };
    chain.protocols = Default::default();
    chain.tokens.discover_mints = false;
    fixture.state.fault("native-receiver");
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("thru", adapter.read_sources(300).await),
        "{:?}",
        portfolio.errors
    );
    let source = &portfolio.sources[&format!("thru/{}/Wallet", wallet())];
    assert_eq!(
        source
            .positions
            .iter()
            .find(|p| p.id == mint())
            .unwrap()
            .amount,
        Some(amount("3"))
    );
    assert!(
        source
            .notices
            .iter()
            .any(|note| note.contains("no markets configured"))
    );
    assert_eq!(fixture.state.count("ListAccounts"), 0);
}

#[tokio::test]
async fn known_mints_fill_existing_batch_capacity_and_quantities_still_refresh() {
    let fixture = Fixture::new().await;
    fixture.state.batch_size.store(500, Ordering::SeqCst);
    let mut config = fixture.config();
    let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
        panic!()
    };
    chain.account_batch_size = 500;
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    let mut portfolio = Portfolio::default();
    for (slot, balance) in [(300, "3"), (301, "1.5")] {
        assert!(
            portfolio.apply_batch("thru", adapter.read_sources(slot).await),
            "{:?}",
            portfolio.errors
        );
        let source = &portfolio.sources[&format!("thru/{}/Wallet", wallet())];
        assert_eq!(source.state_cursor, Some(slot));
        assert_eq!(
            source
                .positions
                .iter()
                .find(|p| p.id == mint())
                .unwrap()
                .amount,
            Some(amount(balance))
        );
        assert!(source.positions.iter().all(|p| p.net_usd.is_none()));
    }
    assert_eq!(
        fixture.state.count("BatchGetRawAccounts"),
        2,
        "Mint metadata added a second batch per refresh"
    );
    assert_eq!(fixture.state.count("GetBlock"), 4);
}

#[tokio::test]
async fn mint_prefetch_does_not_add_a_chunk_when_sentinel_is_explicitly_configured() {
    let fixture = Fixture::new().await;
    let mut config = fixture.config();
    let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
        panic!()
    };
    chain.tokens.discover_mints = false;
    chain.tokens.extra.clear();
    chain.tokens.accounts = vec![addresses::TOKEN_PROGRAM.into()];
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("thru", adapter.read_sources(300).await),
        "{:?}",
        portfolio.errors
    );
    // Wallet + derived WTHRU exactly fill the two-candidate batch. Its sentinel
    // is outside that capacity; there is no room to preload an unused mint.
    assert_eq!(fixture.state.count("BatchGetRawAccounts"), 1);
}

#[tokio::test]
async fn thru_bootstraps_once_batches_at_one_slot_and_never_prices_betanet_assets() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let (_, head) = tokio::join!(adapter.bootstrap(), adapter.head());
    assert_eq!(head.unwrap(), 300);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("thru", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let source = &p.sources[&format!("thru/{}/Wallet", wallet())];
    assert_eq!(source.state_cursor, Some(300));
    let native = source
        .positions
        .iter()
        .find(|p| p.id == NATIVE_THRU)
        .unwrap();
    assert_eq!(native.amount, Some(amount("15")));
    let test = source.positions.iter().find(|p| p.id == mint()).unwrap();
    assert_eq!(test.amount, Some(amount("3")));
    assert_eq!(test.accounts.len(), 3); // two distinct holders plus the mint
    assert_eq!(test.trust, Some(TokenTrust::UserAllowed));
    assert_eq!(p.unpriced(), 2);
    assert_eq!(p.unverified(), 1);
    assert!(
        source
            .positions
            .iter()
            .all(|p| p.price_usd.is_none() && p.net_usd.is_none() && p.assets_usd.is_none())
    );
    assert_eq!(p.total(), Decimal::ZERO);
    assert!(p.incomplete());
    assert!(
        fixture
            .state
            .slots
            .lock()
            .unwrap()
            .iter()
            .all(|slot| *slot == 300)
    );
    assert!(
        p.apply_batch("thru", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    let source = &p.sources[&format!("thru/{}/Wallet", wallet())];
    assert_eq!(
        source
            .positions
            .iter()
            .find(|p| p.id == mint())
            .unwrap()
            .amount,
        Some(amount("1.5"))
    );
    assert_eq!(
        source
            .positions
            .iter()
            .find(|p| p.id == NATIVE_THRU)
            .unwrap()
            .amount,
        Some(amount("25"))
    );
    assert_eq!(fixture.state.count("GetChainInfo"), 1);
    assert_eq!(fixture.state.count("ListAccounts"), 2); // two startup pages only
    assert_eq!(fixture.state.count("GetBlock"), 4);
    assert!(
        fixture
            .server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| r.url.path().starts_with("/thru.services.v1.QueryService/"))
    );
    p.sample();
    assert!(p.history.back().unwrap().assets.is_empty());
}

#[tokio::test]
async fn thru_rejects_invalid_or_incomplete_reads_and_keeps_the_previous_complete_snapshot() {
    for fault in [
        "reorg",
        "wrong-slot",
        "wrong-block-chain",
        "future-version",
        "missing-context",
        "bad-sequence",
        "bad-meta",
        "missing-data",
        "bad-length",
        "wrong-address",
        "bad-program",
        "bad-mint-owner",
        "old-token-layout",
        "old-mint-layout",
        "bad-token-type",
        "bad-mint-type",
        "wrong-token-owner",
        "wrong-token-mint",
        "duplicate",
        "empty-batch",
        "unrequested",
        "missing-mint",
        "grpc-error",
    ] {
        let fixture = Fixture::new().await;
        let adapter = fixture.adapter();
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("thru", adapter.read_sources(300).await),
            "{fault}: {:?}",
            p.errors
        );
        let prior = serde_json::to_value(&p.sources).unwrap();
        fixture.state.fault(fault);
        assert!(
            !p.apply_batch("thru", adapter.read_sources(301).await),
            "accepted {fault}"
        );
        assert_eq!(
            serde_json::to_value(&p.sources).unwrap(),
            prior,
            "replaced snapshot for {fault}"
        );
        assert!(
            p.errors
                .values()
                .all(|e| !e.contains("secret.invalid") && !e.contains("SECRET"))
        );
    }
}

#[tokio::test]
async fn thru_rejects_alphanet_and_other_networks_before_wallet_reads() {
    let fixture = Fixture::new().await;
    fixture.state.chain_id.store(1, Ordering::SeqCst);
    let error = fixture.adapter().head().await.unwrap_err().to_string();
    assert!(error.contains("betanet") && error.contains("chain ID 2"));
    assert_eq!(fixture.state.count("BatchGetRawAccounts"), 0);
    assert_eq!(fixture.state.count("ListAccounts"), 0);
}

#[tokio::test]
async fn thru_discovery_gap_is_visible_but_configured_accounts_still_publish() {
    let fixture = Fixture::new().await;
    fixture.state.fault("empty-registry");
    let mut p = Portfolio::default();
    let adapter = fixture.adapter();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    let source = &p.sources[&format!("thru/{}/Wallet", wallet())];
    assert!(source.notices.iter().any(|n| n.contains("no identities")));
    assert!(
        source
            .positions
            .iter()
            .any(|p| p.id == mint() && p.amount == Some(amount("3")))
    );
    fixture.state.clear();
    assert!(p.apply_batch("thru", adapter.read_sources(301).await));
    assert_eq!(fixture.state.count("ListAccounts"), 1); // cached for this session
}

#[tokio::test]
async fn thru_closed_and_transferred_token_accounts_stop_contributing_at_the_next_slot() {
    let fixture = Fixture::new().await;
    let adapter = fixture.adapter();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    fixture.state.fault("closed");
    assert!(p.apply_batch("thru", adapter.read_sources(301).await));
    let source = &p.sources[&format!("thru/{}/Wallet", wallet())];
    assert_eq!(
        source
            .positions
            .iter()
            .find(|p| p.id == mint())
            .unwrap()
            .amount,
        Some(amount("0.5"))
    );
    fixture.state.fault("transferred");
    assert!(p.apply_batch("thru", adapter.read_sources(302).await));
    let source = &p.sources[&format!("thru/{}/Wallet", wallet())];
    assert_eq!(
        source
            .positions
            .iter()
            .find(|p| p.id == mint())
            .unwrap()
            .amount,
        Some(amount("1"))
    );
}

#[tokio::test]
async fn thru_frozen_balances_remain_owned_and_explicit_accounts_are_not_counted_twice() {
    let fixture = Fixture::new().await;
    fixture.state.fault("frozen");
    let mut config = fixture.config();
    let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
        panic!()
    };
    // User explicitly lists the same seed-zero holder that was also derived.
    use sha2::{Digest, Sha256};
    let seed = Sha256::new()
        .chain_update(addresses::decode(&wallet()).unwrap())
        .chain_update(addresses::decode(&mint()).unwrap())
        .chain_update([0u8; 32])
        .finalize();
    let account = addresses::encode(
        &Sha256::new()
            .chain_update(addresses::decode(addresses::TOKEN_PROGRAM).unwrap())
            .chain_update([0])
            .chain_update(seed)
            .finalize()
            .into(),
    );
    chain.tokens.accounts.push(account);
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    let test = p
        .sources
        .values()
        .flat_map(|s| &s.positions)
        .find(|p| p.id == mint())
        .unwrap();
    assert_eq!(test.amount, Some(amount("3")));
    assert!(test.details.contains("frozen balance present: true"));
}

#[test]
fn thru_addresses_configuration_and_cadence_are_network_specific() {
    for bytes in [[0u8; 32], [0xffu8; 32], [0x80u8; 32]] {
        assert_eq!(
            addresses::decode(&addresses::encode(&bytes)).unwrap(),
            bytes
        );
    }
    assert!(addresses::decode(addresses::TOKEN_PROGRAM).is_ok());
    let mut corrupt = wallet().into_bytes();
    corrupt[45] = if corrupt[45] == b'A' { b'B' } else { b'A' };
    assert!(addresses::decode(std::str::from_utf8(&corrupt).unwrap()).is_err());
    assert!(addresses::decode(&bs58::encode([42u8; 32]).into_string()).is_err());
    let text = format!(
        "[[wallets]]\nlabel='Betanet'\naddress='{0}'\nchains = [\"thru\"]\n\n[chains.thru]\n",
        wallet()
    );
    let config: Config = toml::from_str(&text).unwrap();
    config.validate().unwrap();
    let runtime = tracker::adapters(&config).unwrap().remove(0);
    assert_eq!(runtime.id, "thru");
    assert_eq!(runtime.refresh_every, 100);
    let ChainSettings::Thru(chain) = &config.chains["thru"] else {
        panic!()
    };
    assert_eq!(chain.rpc_url, "https://rpc.betanet.thru.org");
    assert_eq!(chain.account_batch_size, 500);
    for invalid in [
        "network='alphanet'",
        "refresh_every_slots=0",
        "account_batch_size=1000",
        "poll_interval_ms=0",
    ] {
        assert!(
            toml::from_str::<Config>(&format!("{text}\n{invalid}"))
                .map_or(true, |c| c.validate().is_err())
        );
    }
    assert!(
        toml::from_str::<Config>(&format!(
            "{text}\n[chains.thru.prices]\napi_url='https://coins.llama.fi'"
        ))
        .is_err()
    );
    let filters = format!(
        "{text}\n[tokens]\nignore=['{NATIVE_THRU}']\ninclude=['{}']\nallow=['{}']",
        mint(),
        mint()
    );
    toml::from_str::<Config>(&filters)
        .unwrap()
        .validate()
        .unwrap();
}

#[tokio::test]
async fn thru_catalog_budget_errors_retry_with_a_bound_and_do_not_block_known_balances() {
    let fixture = Fixture::new().await;
    fixture.state.fault("catalog-budget");
    let adapter = fixture.adapter();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    assert_eq!(fixture.state.count("ListAccounts"), 3);
    let source = &p.sources[&format!("thru/{}/Wallet", wallet())];
    assert!(source.notices.iter().any(|n| n.contains("gRPC status 8")));
    assert!(
        source
            .notices
            .iter()
            .all(|n| !n.contains("secret.invalid") && !n.contains("SECRET"))
    );
    assert!(
        source
            .positions
            .iter()
            .any(|p| p.id == mint() && p.amount == Some(amount("3")))
    );
    assert!(p.apply_batch("thru", adapter.read_sources(301).await));
    assert_eq!(fixture.state.count("ListAccounts"), 3);
}

#[tokio::test]
async fn thru_multiwallet_reads_follow_the_current_token_owner_at_one_slot() {
    let fixture = Fixture::new().await;
    fixture.state.fault("transferred");
    let mut config = fixture.config();
    let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
        panic!()
    };
    chain.wallets.push(crypto_portfolio_tui::config::Wallet {
        label: "Second wallet".into(),
        address: wallet2(),
    });
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    let first = &p.sources[&format!("thru/{}/Wallet", wallet())];
    let second = &p.sources[&format!("thru/{}/Wallet", wallet2())];
    assert_eq!(
        first
            .positions
            .iter()
            .find(|p| p.id == mint())
            .unwrap()
            .amount,
        Some(amount("2.5"))
    );
    assert_eq!(
        second
            .positions
            .iter()
            .find(|p| p.id == mint())
            .unwrap()
            .amount,
        Some(amount("0.5"))
    );
    assert_eq!(
        second
            .positions
            .iter()
            .find(|p| p.id == NATIVE_THRU)
            .unwrap()
            .amount,
        Some(amount("5"))
    );
    assert_eq!(first.state_cursor, second.state_cursor);
}

#[tokio::test]
async fn thru_tui_displays_unpriced_native_and_explicit_tokens_while_unknown_tokens_stay_hidden() {
    use crypto_portfolio_tui::{
        config::ChartConfig,
        ui::{self, View},
    };
    use ratatui::{Terminal, backend::TestBackend};
    let fixture = Fixture::new().await;
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", fixture.adapter().read_sources(300).await));
    let mut terminal = Terminal::new(TestBackend::new(160, 50)).unwrap();
    let mut view = View {
        chain: Some("thru".into()),
        ..View::default()
    };
    terminal
        .draw(|frame| {
            ui::draw(
                frame,
                &p,
                &mut view,
                &fixture.config().tokens,
                &ChartConfig::default(),
                false,
            )
        })
        .unwrap();
    let content = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(content.contains("2 shown · 1 hidden"), "{content}");
    assert!(content.contains("THRU") && content.contains("TEST") && content.contains("unpriced"));
    assert!(!content.contains("UNKNOWN"));
    view.show_hidden = true;
    terminal
        .draw(|frame| {
            ui::draw(
                frame,
                &p,
                &mut view,
                &fixture.config().tokens,
                &ChartConfig::default(),
                false,
            )
        })
        .unwrap();
    let content = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(content.contains("UNKNOWN"));
}

#[test]
fn thru_loading_preserves_address_case_and_accepts_native_and_mint_filters() {
    let path = std::env::temp_dir().join(format!(
        "portfolio-thru-{}-{}.toml",
        std::process::id(),
        jiff::Timestamp::now().as_nanosecond()
    ));
    let text = format!(
        "[[wallets]]\nlabel='Betanet'\naddress='{0}'\nchains = [\"thru\"]\n\n[chains.thru]\n[tokens]\nallow=['{1}']\nignore=['{NATIVE_THRU}']",
        wallet(),
        mint()
    );
    std::fs::write(&path, text).unwrap();
    let config = Config::load(&path);
    std::fs::remove_file(path).unwrap();
    let config = config.unwrap();
    let ChainSettings::Thru(chain) = &config.chains["thru"] else {
        panic!()
    };
    assert_eq!(chain.wallets[0].address, wallet());
    assert_eq!(config.tokens.allow, vec![mint()]);
    assert!(!chain.tokens.discover_mints);
}

#[tokio::test]
async fn thru_aggregates_full_u64_balances_without_float_rounding_or_u64_overflow() {
    let fixture = Fixture::new().await;
    fixture.state.fault("large-balance");
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", fixture.adapter().read_sources(300).await));
    let source = &p.sources[&format!("thru/{}/Wallet", wallet())];
    assert_eq!(
        source
            .positions
            .iter()
            .find(|p| p.id == mint())
            .unwrap()
            .amount,
        Some(amount("36893488147419.103230"))
    );
    assert_eq!(
        source
            .positions
            .iter()
            .find(|p| p.id == NATIVE_THRU)
            .unwrap()
            .amount,
        Some(amount("184467440737.09551615"))
    );
}

#[tokio::test]
async fn wallet_selection_limits_thru_discovery_and_account_batches() {
    let fixture = Fixture::new().await;
    let mut config = fixture.config();
    let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
        panic!()
    };
    chain.wallets.push(crypto_portfolio_tui::config::Wallet {
        label: "Other".into(),
        address: wallet2(),
    });
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    assert_eq!(adapter.wallet_addresses().len(), 2);
    assert!(adapter.for_wallet("unconfigured").is_none());
    let selected = adapter.for_wallet(&wallet()).unwrap();
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_scoped_batch("thru", Some(&wallet()), selected.read_sources(300).await),
        "{:?}",
        portfolio.errors
    );
    assert!(
        portfolio
            .sources
            .values()
            .all(|source| source.wallet == wallet())
    );
}
