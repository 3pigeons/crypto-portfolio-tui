use anyhow::Result;
use async_trait::async_trait;
use crypto_portfolio_tui::{
    chains::solana::{
        SOL_MINT, Solana, TOKEN_2022_PROGRAM, TOKEN_PROGRAM,
        jupiter::{Price, Prices, Registry, parse_prices},
        parse_token_accounts,
        protocols::kamino::parse_portfolio,
    },
    config::{ChainConfig, Config, TokenFilter, Wallet},
    demo,
    model::Portfolio,
    tracker::{ChainAdapter, ChainRuntime, Engine, RefreshSchedule, SourceResult},
    ui::{self, View},
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_partial_json, method, path},
};

fn wallet() -> Wallet {
    Wallet {
        label: "Test".into(),
        address: bs58::encode([42; 32]).into_string(),
    }
}

fn chain_config(rpc_url: String) -> ChainConfig {
    ChainConfig {
        rpc_url,
        rpc_url_env: None,
        rpc: Default::default(),
        refresh_every_slots: 20,
        poll_interval_ms: 1000,
        commitment: "confirmed".into(),
        kamino: true,
        native_stake: false,
        jup_staking: false,
        lending: crypto_portfolio_tui::config::LendingConfig {
            juplend: false,
            project0: false,
            save: false,
        },
        liquidity: crypto_portfolio_tui::config::LiquidityConfig {
            enabled: false,
            ..Default::default()
        },
        jupiter: crypto_portfolio_tui::config::JupiterConfig {
            nav_fallback: false,
            ..Default::default()
        },
        wallets: vec![wallet()],
    }
}

fn protocol_fixture() -> Value {
    let now = Timestamp::now().to_string();
    let state = json!({"indexed":true,"positionsRefreshedOn":now,"pricesRefreshedOn":now,"appliedSlot":123,"errors":[]});
    json!({
        "timestamp":now, "sections":{"lending":state,"multiply":state},
        "lending":[{"obligation":"loan-one","market":"market-one","totalDepositValue":"1000.123456789012345678","totalBorrowValue":"400.000000000000000001","netValue":"9999999","ltv":"0.4","liquidationLtv":"0.8","deposits":[],"borrows":[]}],
        "multiply":[{"obligation":"loan-two","market":"market-one","totalDepositValue":"900","totalBorrowValue":"600","netValue":"300","ltv":"0.666","liquidationLtv":"0.9","deposits":[],"borrows":[]}],
        "leverage":[],"liquidity":[],"earn":[],"privateCredit":[],"staking":[]
    })
}

fn empty_protocol_fixture() -> Value {
    let mut data = protocol_fixture();
    for section in ["lending", "multiply"] {
        data[section] = json!([]);
        data["sections"][section] = json!({
            "indexed": false,
            "positionsRefreshedOn": null,
            "pricesRefreshedOn": null,
            "appliedSlot": 123,
            "errors": []
        });
    }
    data
}

fn token_account(mint: &str, amount: &str, decimals: u8) -> Value {
    json!({"account":{"data":{"parsed":{"info":{"mint":mint,"tokenAmount":{"amount":amount,"decimals":decimals,"uiAmount":9999999999.99}}}}}})
}

#[test]
fn config_rejects_duplicate_wallets_invalid_intervals_and_unknown_chains() {
    let mut c = Config {
        collection: Default::default(),
        chains: BTreeMap::from([(
            "solana".into(),
            chain_config("https://example.com".into()).into(),
        )]),
        tokens: TokenFilter::default(),
        chart: Default::default(),
        activity: Default::default(),
    };
    assert!(c.validate().is_ok());
    c.chains
        .get_mut("solana")
        .unwrap()
        .as_solana_mut()
        .unwrap()
        .wallets
        .push(wallet());
    assert!(c.validate().unwrap_err().to_string().contains("Duplicate"));
    c.chains
        .get_mut("solana")
        .unwrap()
        .as_solana_mut()
        .unwrap()
        .wallets
        .pop();
    c.chains
        .get_mut("solana")
        .unwrap()
        .as_solana_mut()
        .unwrap()
        .refresh_every_slots = 0;
    assert!(c.validate().is_err());
    c.chains.insert(
        "ethereum".into(),
        chain_config("https://example.com".into()).into(),
    );
    assert!(c.validate().is_err());
}

#[test]
fn example_config_parses_and_prompts_for_a_real_wallet() {
    let example: Config = toml::from_str(include_str!("../portfolio.example.toml")).unwrap();
    assert!(
        example
            .validate()
            .unwrap_err()
            .to_string()
            .contains("Invalid Solana wallet")
    );
    let mut value = example;
    value
        .chains
        .get_mut("solana")
        .unwrap()
        .as_solana_mut()
        .unwrap()
        .wallets = vec![wallet()];
    assert!(value.validate().is_ok());
}

#[test]
fn chart_threshold_defaults_to_one_percent_and_rejects_out_of_range_values() {
    let without_chart: Config = toml::from_str(
        include_str!("../portfolio.example.toml")
            .split("[chart]")
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(without_chart.chart.others_below_percent, Decimal::ONE);
    let mut config: Config = toml::from_str(include_str!("../portfolio.example.toml")).unwrap();
    config
        .chains
        .get_mut("solana")
        .unwrap()
        .as_solana_mut()
        .unwrap()
        .wallets = vec![wallet()];
    assert_eq!(config.chart.others_below_percent, Decimal::ONE);
    for value in [Decimal::ZERO, Decimal::new(5, 1), Decimal::from(100)] {
        config.chart.others_below_percent = value;
        assert!(config.validate().is_ok());
    }
    for value in [Decimal::NEGATIVE_ONE, Decimal::from(101)] {
        config.chart.others_below_percent = value;
        assert!(
            config
                .validate()
                .unwrap_err()
                .to_string()
                .contains("others_below_percent")
        );
    }
}

#[test]
fn aggregates_integer_token_units_without_float_precision_loss() {
    let response = json!({"value":[token_account("mint", "18446744073709551615", 9), token_account("mint", "1", 9)]});
    let mut amounts = BTreeMap::new();
    parse_token_accounts(&response, &mut amounts, &mut vec![]).unwrap();
    assert_eq!(amounts["mint"].to_string(), "18446744073.709551616");
    assert!(parse_token_accounts(&json!({"bad":[]}), &mut amounts, &mut vec![]).is_err());
}

#[test]
fn unsupported_decimals_are_reported_instead_of_being_rounded_to_zero() {
    let mut notices = vec![];
    let mut amounts = BTreeMap::new();
    parse_token_accounts(
        &json!({"value":[token_account("odd-mint", "1", 30)]}),
        &mut amounts,
        &mut notices,
    )
    .unwrap();
    assert!(amounts.is_empty());
    assert_eq!(notices.len(), 1);
}

#[test]
fn jupiter_quotes_are_mint_keyed_and_respect_slot_freshness() {
    let prices = parse_prices(
        &json!({
            "legit":{"usdPrice":100.1234567890123,"blockId":1000},
            "impostor":{"usdPrice":999999,"blockId":1000}
        }),
        &std::collections::BTreeSet::from(["legit".into()]),
    )
    .unwrap();
    assert_eq!(prices["legit"].usd.to_string(), "100.1234567890123");
    assert!(!prices.contains_key("impostor"));
    assert!(prices["legit"].fresh(1100, 300));
    assert!(!prices["legit"].fresh(1301, 300));
    assert!(!prices["legit"].fresh(900, 300));
}

#[test]
fn kamino_equity_subtracts_debt_once_and_preserves_precision() {
    let source = parse_portfolio(&protocol_fixture(), &wallet(), 500).unwrap();
    assert!(source.notices.is_empty());
    assert_eq!(
        source.positions[0].net_usd.unwrap().to_string(),
        "600.123456789012345677"
    );
    assert_eq!(source.positions[1].net_usd, Some(Decimal::from(300)));
    let mut state = Portfolio::default();
    state.apply("kamino".into(), Ok(source));
    assert_eq!(state.total().to_string(), "900.123456789012345677");
}

#[test]
fn kamino_partial_indexing_missing_prices_and_duplicate_obligations_are_visible() {
    let mut data = protocol_fixture();
    data["sections"]["lending"]["indexed"] = json!(false);
    data["sections"]["multiply"]["pricesRefreshedOn"] = json!("2000-01-01T00:00:00Z");
    data["sections"]["lending"]["errors"] = json!([{"code":"klend-slot-stale"}]);
    data["lending"][0]["totalBorrowValue"] = Value::Null;
    let source = parse_portfolio(&data, &wallet(), 10).unwrap();
    assert!(source.positions[0].net_usd.is_none());
    assert!(source.notices.len() >= 3);
    data["multiply"][0]["obligation"] = json!("loan-one");
    assert!(parse_portfolio(&data, &wallet(), 10).is_err());
}

#[test]
fn kamino_empty_unindexed_sections_do_not_make_the_portfolio_partial() {
    for omit_optional_errors in [false, true] {
        let mut data = empty_protocol_fixture();
        if omit_optional_errors {
            for section in ["lending", "multiply"] {
                data["sections"][section]
                    .as_object_mut()
                    .unwrap()
                    .remove("errors");
            }
        }
        let source = parse_portfolio(&data, &wallet(), 123).unwrap();
        assert!(source.positions.is_empty());
        assert!(source.notices.is_empty());
        assert!(source.freshness.contains("lending no positions reported"));
        assert!(source.freshness.contains("multiply no positions reported"));
        assert!(source.freshness.contains("API applied slot 123"));
        assert_eq!(source.state_cursor, None);
        let mut state = Portfolio::default();
        state.apply("kamino".into(), Ok(source));
        assert!(!state.incomplete());
    }
}

#[test]
fn kamino_empty_section_does_not_hide_the_other_sections_assets_or_debt() {
    for active in ["lending", "multiply"] {
        let full = protocol_fixture();
        let mut data = empty_protocol_fixture();
        data[active] = full[active].clone();
        data["sections"][active] = full["sections"][active].clone();
        let source = parse_portfolio(&data, &wallet(), 123).unwrap();
        assert_eq!(source.positions.len(), 1);
        assert!(source.notices.is_empty());
        let position = &source.positions[0];
        assert_eq!(
            position.assets_usd.unwrap() - position.debt_usd.unwrap(),
            position.net_usd.unwrap()
        );
        assert!(position.debt_usd.unwrap() > Decimal::ZERO);
    }
}

#[test]
fn kamino_empty_results_with_errors_or_incomplete_metadata_remain_partial() {
    for section in ["lending", "multiply"] {
        for (field, value) in [
            ("errors", json!([{"code": "klend-slot-unavailable"}])),
            ("appliedSlot", Value::Null),
            ("appliedSlot", json!(0)),
            ("positionsRefreshedOn", json!("invalid-date")),
            ("pricesRefreshedOn", json!("2000-01-01T00:00:00Z")),
        ] {
            let mut data = empty_protocol_fixture();
            data["sections"][section][field] = value;
            let source = parse_portfolio(&data, &wallet(), 123).unwrap();
            assert!(!source.notices.is_empty(), "{section}/{field}");
            if field == "errors" {
                assert!(
                    source
                        .notices
                        .contains(&format!("{section}: klend-slot-unavailable"))
                );
            }
            let mut state = Portfolio::default();
            state.apply("kamino".into(), Ok(source));
            assert!(state.incomplete(), "{section}/{field}");
        }
        for missing in ["positionsRefreshedOn", "pricesRefreshedOn", "appliedSlot"] {
            let mut data = empty_protocol_fixture();
            data["sections"][section]
                .as_object_mut()
                .unwrap()
                .remove(missing);
            assert!(
                !parse_portfolio(&data, &wallet(), 123)
                    .unwrap()
                    .notices
                    .is_empty(),
                "{section}/{missing}"
            );
        }
    }
}

#[test]
fn kamino_unindexed_positions_still_report_missing_freshness_and_preserve_debt() {
    let full = protocol_fixture();
    let mut data = empty_protocol_fixture();
    data["lending"] = full["lending"].clone();
    let source = parse_portfolio(&data, &wallet(), 123).unwrap();
    assert_eq!(source.positions.len(), 1);
    assert_eq!(
        source.positions[0].debt_usd.unwrap().to_string(),
        "400.000000000000000001"
    );
    for notice in [
        "lending is not indexed yet",
        "lending positionsRefreshedOn unavailable",
        "lending pricesRefreshedOn unavailable",
    ] {
        assert!(source.notices.iter().any(|n| n == notice), "{notice}");
    }
}

#[test]
fn kamino_malformed_sections_are_never_treated_as_empty_positions() {
    for section in ["lending", "multiply"] {
        for value in [Value::Null, json!({}), json!("unavailable")] {
            let mut data = empty_protocol_fixture();
            data[section] = value.clone();
            assert!(parse_portfolio(&data, &wallet(), 123).is_err());
            let mut data = empty_protocol_fixture();
            data["sections"][section]["errors"] = value;
            assert!(parse_portfolio(&data, &wallet(), 123).is_err());
        }
        let mut data = empty_protocol_fixture();
        data["sections"][section] = Value::Null;
        assert!(parse_portfolio(&data, &wallet(), 123).is_err());
    }
    assert!(parse_portfolio(&json!({"error": "upstream failure"}), &wallet(), 123).is_err());
}

#[test]
fn filters_hide_spam_and_dust_without_changing_priced_net_worth() {
    let state = demo::portfolio();
    let before = state.total();
    let positions = &state.sources["solana/DemoMainWallet/Wallet"].positions;
    let unknown = positions.iter().find(|p| p.net_usd.is_none()).unwrap();
    let mut filter = TokenFilter::default();
    assert!(ui::hidden(unknown, &filter));
    filter.include.push(unknown.mint.clone().unwrap());
    assert!(!ui::hidden(unknown, &filter));
    filter.min_display_usd = Decimal::from(1_000_000);
    assert!(ui::hidden(&positions[0], &filter));
    assert_eq!(state.total(), before);
    let mut ignored = positions[0].clone();
    ignored.ignored = true;
    filter.include.push(ignored.mint.clone().unwrap());
    assert!(ui::hidden(&ignored, &filter)); // Ignore wins over include.
    let mut changed = state.clone();
    changed
        .sources
        .get_mut("solana/DemoMainWallet/Wallet")
        .unwrap()
        .positions[0]
        .ignored = true;
    assert_eq!(changed.total(), before - positions[0].net_usd.unwrap());
}

#[test]
fn last_good_sources_survive_failures_and_history_does_not_draw_false_losses() {
    let mut state = Portfolio::default();
    let mut source = demo::portfolio()
        .sources
        .remove("solana/DemoMainWallet/Wallet")
        .unwrap();
    state.apply("wallet".into(), Ok(source.clone()));
    state.sample();
    assert_eq!(state.history.len(), 1); // Unpriced unsolicited tokens do not suppress charting.
    source.positions.reverse();
    state.apply("wallet".into(), Ok(source.clone()));
    state.sample();
    assert_eq!(state.history.len(), 2); // API row ordering does not change coverage.
    let value = state.total();
    state.apply("wallet".into(), Err(anyhow::anyhow!("RPC unavailable")));
    state.sample();
    assert_eq!(state.total(), value);
    assert_eq!(state.history.len(), 2);
    source
        .positions
        .iter_mut()
        .find(|p| p.net_usd.is_some())
        .unwrap()
        .net_usd = None; // Price coverage changed.
    state.apply("wallet".into(), Ok(source));
    state.sample();
    assert_eq!(state.history.len(), 3); // Keep the continuous composition history.
    assert!(state.history.back().unwrap().partial);
    assert!(state.errors.is_empty());
}

#[test]
fn a_refresh_commits_all_sources_together_or_retains_the_entire_previous_snapshot() {
    let mut state = demo::portfolio();
    let before = state.total();
    let old_wallet = state.sources["solana/DemoMainWallet/Wallet"].clone();
    let mut new_wallet = old_wallet.clone();
    new_wallet.positions[0].net_usd = Some(Decimal::from(1));
    new_wallet.state_cursor = Some(300_000_040);
    new_wallet.cursor = 300_000_040;
    assert!(!state.apply_batch(
        "solana",
        vec![
            (
                "solana/DemoMainWallet/Wallet".into(),
                Ok(new_wallet.clone())
            ),
            (
                "solana/DemoMainWallet/Kamino".into(),
                Err(anyhow::anyhow!("protocol read failed"))
            ),
        ]
    ));
    assert_eq!(state.total(), before);
    assert_eq!(
        state.sources["solana/DemoMainWallet/Wallet"].state_cursor,
        old_wallet.state_cursor
    );
    assert_eq!(state.chains["solana"].snapshot_cursor, Some(300_000_020));
    let protocol = state.sources["solana/DemoMainWallet/Kamino"].clone();
    assert!(state.apply_batch(
        "solana",
        vec![
            ("solana/DemoMainWallet/Wallet".into(), Ok(new_wallet)),
            ("solana/DemoMainWallet/Kamino".into(), Ok(protocol)),
        ]
    ));
    assert_ne!(state.total(), before);
    assert_eq!(state.chains["solana"].snapshot_cursor, Some(300_000_040));
    assert!(state.errors.is_empty());
}

#[test]
fn solana_sources_can_publish_at_independent_slots_without_claiming_a_shared_cursor() {
    let mut state = demo::portfolio();
    let a = state.sources["solana/DemoMainWallet/Wallet"].clone();
    let mut b = a.clone();
    b.wallet = "second-wallet".into();
    b.state_cursor = Some(a.state_cursor.unwrap() + 1);
    assert!(state.apply_batch(
        "solana",
        vec![
            ("solana/a".into(), Ok(a.clone())),
            ("solana/b".into(), Ok(b.clone()))
        ]
    ));
    assert_eq!(state.chains["solana"].snapshot_cursor, None);
    b.state_cursor = None;
    assert!(state.apply_scoped_batch(
        "solana",
        Some("second-wallet"),
        vec![("solana/b".into(), Ok(b))]
    ));
    assert_eq!(state.chains["solana"].snapshot_cursor, None);
    assert!(state.errors.is_empty());

    // The relaxed Solana rule must not weaken other chains' state guards.
    let mut evm_a = a.clone();
    evm_a.chain = "ethereum".into();
    let mut evm_b = evm_a.clone();
    evm_b.wallet = "second-wallet".into();
    evm_b.state_cursor = Some(evm_a.state_cursor.unwrap() + 1);
    assert!(!state.apply_batch(
        "ethereum",
        vec![
            ("ethereum/a".into(), Ok(evm_a)),
            ("ethereum/b".into(), Ok(evm_b))
        ]
    ));
    assert!(state.errors["ethereum/snapshot"].contains("one RPC state slot"));
}

#[test]
fn incomplete_or_regressed_account_responses_are_rejected_instead_of_showing_partial_balances() {
    let adapter = Solana::new(
        chain_config("https://example.com".into()),
        TokenFilter::default(),
    )
    .unwrap();
    let keys = vec![wallet().address, bs58::encode([11; 32]).into_string()];
    assert!(
        adapter
            .parse_wallet_snapshot(
                &keys,
                &json!({"context":{"slot":110},"value":[null]}),
                100,
                None
            )
            .is_err()
    );
    assert!(
        adapter
            .parse_wallet_snapshot(
                &keys,
                &json!({"context":{"slot":99},"value":[null,null]}),
                100,
                None
            )
            .is_err()
    );
}

#[test]
fn snapshot_attributes_exact_mon_balance_to_its_on_chain_owner_and_account() {
    let mint = "CrAr4RRJMBVwRsZtT62pEhfA9H5utymC2mVx8e7FreP2";
    let adapter = Solana::new(
        chain_config("https://example.com".into()),
        TokenFilter::default(),
    )
    .unwrap();
    let registry = Registry::parse(&json!([
        {"id":mint,"symbol":"MON","isVerified":true}
    ]))
    .unwrap();
    let token_key = bs58::encode([11; 32]).into_string();
    let keys = vec![wallet().address, token_key.clone()];
    let mut token = token_account(mint, "2095181667021", 8)["account"].clone();
    token["owner"] = json!(TOKEN_PROGRAM);
    token["data"]["parsed"]["info"]["owner"] = json!(wallet().address);
    let mut response = json!({
        "context":{"slot":110},
        "value":[{"lamports":0,"owner":"11111111111111111111111111111111"},token]
    });
    let sources = adapter
        .parse_wallet_snapshot(&keys, &response, 100, Some(&registry))
        .unwrap();
    let position = &sources[0].positions[0];
    assert_eq!(position.mint.as_deref(), Some(mint));
    assert_eq!(position.name, "MON");
    assert_eq!(position.amount.unwrap().to_string(), "20951.81667021");
    assert_eq!(position.accounts, vec![token_key]);
    assert_eq!(sources[0].state_cursor, Some(110));

    // Discovery does not establish ownership: only the account at snapshot S does.
    response["value"][1]["data"]["parsed"]["info"]["owner"] =
        json!(bs58::encode([43; 32]).into_string());
    let sources = adapter
        .parse_wallet_snapshot(&keys, &response, 100, Some(&registry))
        .unwrap();
    assert!(sources[0].positions.is_empty());
}

#[tokio::test]
async fn over_one_hundred_accounts_use_one_verified_shared_slot_batch() {
    let server = MockServer::start().await;
    let accounts: Vec<_> = (1..=100)
        .map(|i| json!({"pubkey":bs58::encode([i;32]).into_string()}))
        .collect();
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"method":"getTokenAccountsByOwner"}),
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"result":{"context":{"slot":100},"value":accounts}})),
        )
        .expect(2)
        .mount(&server)
        .await;
    let mut config = chain_config(server.uri());
    config.wallets = vec![Wallet {
        label: "Test".into(),
        address: bs58::encode([200; 32]).into_string(),
    }];
    let adapter = Solana::new(config, TokenFilter::default()).unwrap();
    Mock::given(method("POST"))
        .and(|r:&wiremock::Request|r.body_json::<Value>().unwrap().is_array())
        .respond_with(|r:&wiremock::Request| {
            let body:Value=r.body_json().unwrap();
            let entries=body.as_array().unwrap();assert_eq!(entries.len(),2);
            let replies=entries.iter().rev().map(|entry| {
                let keys=entry["params"][0].as_array().unwrap();assert!(keys.len()<=100);
                let values=keys.iter().map(|key|if key==&bs58::encode([200;32]).into_string(){json!({"lamports":1_000_000_000,"owner":"11111111111111111111111111111111"})}else{Value::Null}).collect::<Vec<_>>();
                json!({"jsonrpc":"2.0","id":entry["id"],"result":{"context":{"slot":200},"value":values}})
            }).collect::<Vec<_>>();
            ResponseTemplate::new(200).set_body_json(json!(replies))
        }).expect(1).mount(&server).await;
    let sources = adapter.wallets(100, None).await.unwrap();
    assert_eq!(sources[0].state_cursor, Some(200));
    assert_eq!(sources[0].positions[0].amount, Some(Decimal::ONE));
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[test]
fn slot_schedule_handles_startup_jumps_and_regressions() {
    let mut schedule = RefreshSchedule::new(20);
    assert!(schedule.due(100));
    schedule.attempted(100);
    assert!(!schedule.due(100));
    assert!(!schedule.due(119));
    assert!(schedule.due(125));
    schedule.attempted(125);
    assert!(!schedule.due(130));
    assert!(schedule.due(120)); // A rollback/replaced RPC resets the baseline.
    schedule.attempted(120);
    assert!(!schedule.due(139));
    assert!(schedule.due(140));
}

#[tokio::test]
async fn solana_balances_come_from_one_snapshot_after_address_only_discovery() {
    use wiremock::Request;
    let server = MockServer::start().await;
    let token_mint = bs58::encode([7; 32]).into_string();
    let spl_key = bs58::encode([11; 32]).into_string();
    let token2022_key = bs58::encode([12; 32]).into_string();
    for (program, key, slot) in [
        (TOKEN_PROGRAM, &spl_key, 101),
        (TOKEN_2022_PROGRAM, &token2022_key, 102),
    ] {
        Mock::given(method("POST")).and(body_partial_json(json!({"method":"getTokenAccountsByOwner","params":[wallet().address,{"programId":program},{"encoding":"base64","dataSlice":{"offset":0,"length":0},"commitment":"confirmed","minContextSlot":100}]})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"result":{"context":{"slot":slot},"value":[{"pubkey":key}]}}))).expect(1).mount(&server).await;
    }
    let returned_mint = token_mint.clone();
    let returned_spl = spl_key.clone();
    Mock::given(method("POST")).and(body_partial_json(json!({"method":"getMultipleAccounts"})))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            assert_eq!(body["params"][1]["minContextSlot"],102);
            let keys = body["params"][0].as_array().unwrap();
            assert_eq!(keys.len(),3);
            let accounts: Vec<_> = keys.iter().map(|key| {
                if key == &wallet().address { return json!({"lamports":1_000_000_001u64,"owner":"11111111111111111111111111111111"}); }
                let spl = key == &returned_spl;
                let mut account = token_account(if spl { SOL_MINT } else { &returned_mint },if spl { "250000000" } else { "4242" },if spl { 9 } else { 2 })["account"].clone();
                account["owner"] = json!(if spl { TOKEN_PROGRAM } else { TOKEN_2022_PROGRAM });
                account["data"]["parsed"]["info"]["owner"] = json!(wallet().address);
                account
            }).collect();
            ResponseTemplate::new(200).set_body_json(json!({"result":{"context":{"slot":110},"value":accounts}}))
        }).expect(1).mount(&server).await;
    let adapter = Solana::new(
        chain_config(server.uri()),
        TokenFilter {
            ignore: vec![token_mint.clone()],
            ..Default::default()
        },
    )
    .unwrap();
    let prices = Prices::from([(
        SOL_MINT.into(),
        Price {
            provenance: None,
            usd: Decimal::from(100),
            block_id: 100,
        },
    )]);
    let mut source = adapter.wallets(100, None).await.unwrap().remove(0);
    adapter.value_wallet(&mut source, &prices, 112);
    let sol = source
        .positions
        .iter()
        .find(|p| p.mint.as_deref() == Some(SOL_MINT))
        .unwrap();
    assert_eq!(sol.amount.unwrap().to_string(), "1.250000001");
    assert_eq!(
        sol.net_usd.unwrap(),
        "125.0000001".parse::<Decimal>().unwrap()
    );
    assert_eq!(sol.price_slot, Some(100));
    assert_eq!(source.state_cursor, Some(110));
    assert_eq!(source.cursor, 110);
    assert!(
        source
            .positions
            .iter()
            .find(|p| p.mint.as_deref() == Some(&token_mint))
            .unwrap()
            .ignored
    );
    assert!(source.freshness.contains("balances slot 110"));
}

#[tokio::test]
async fn rpc_errors_do_not_leak_provider_urls_or_credentials() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"error":{"code":-32005,"message":"Error at https://rpc.example/SECRET_KEY"}}),
        ))
        .mount(&server)
        .await;
    let adapter = Solana::new(chain_config(server.uri()), TokenFilter::default()).unwrap();
    let error = adapter.slot().await.unwrap_err().to_string();
    assert!(error.contains("-32005"));
    assert!(!error.contains("SECRET_KEY"));
}

#[tokio::test]
async fn kamino_http_matches_documented_portfolio_shape() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/portfolio/{}", wallet().address)))
        .respond_with(ResponseTemplate::new(200).set_body_json(protocol_fixture()))
        .expect(1)
        .mount(&server)
        .await;
    let mut adapter = Solana::new(chain_config(server.uri()), TokenFilter::default()).unwrap();
    adapter.api_url = server.uri();
    let source = adapter.kamino(&wallet(), 10).await.unwrap();
    assert_eq!(source.positions.len(), 2);
    assert!(source.notices.is_empty());
}

#[tokio::test]
async fn kamino_http_empty_portfolio_needs_no_extra_requests_or_notices() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/portfolio/{}", wallet().address)))
        .respond_with(ResponseTemplate::new(200).set_body_json(empty_protocol_fixture()))
        .expect(1)
        .mount(&server)
        .await;
    let mut adapter = Solana::new(chain_config(server.uri()), TokenFilter::default()).unwrap();
    adapter.api_url = server.uri();
    let source = adapter.kamino(&wallet(), 123).await.unwrap();
    assert!(source.positions.is_empty());
    assert!(source.notices.is_empty());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn kamino_http_failure_retains_the_previous_assets_and_debt() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/portfolio/{}", wallet().address)))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    let mut adapter = Solana::new(chain_config(server.uri()), TokenFilter::default()).unwrap();
    adapter.api_url = server.uri();
    let source = parse_portfolio(&protocol_fixture(), &wallet(), 123).unwrap();
    let previous = source.positions.clone();
    let key = format!("solana/{}/Kamino", wallet().address);
    let mut state = Portfolio::default();
    state.apply(key.clone(), Ok(source));
    let result = adapter.kamino(&wallet(), 124).await;
    assert!(result.is_err());
    state.apply(key.clone(), result);
    assert!(state.errors[&key].contains("HTTP 404"));
    for (actual, expected) in state.sources[&key].positions.iter().zip(previous) {
        assert_eq!(actual.assets_usd, expected.assets_usd);
        assert_eq!(actual.debt_usd, expected.debt_usd);
        assert_eq!(actual.net_usd, expected.net_usd);
    }
}

struct FakeChain {
    id: String,
    cursor: AtomicU64,
    reads: AtomicU64,
    fail: AtomicBool,
    snapshot_offset: u64,
}

#[async_trait]
impl ChainAdapter for FakeChain {
    async fn head(&self) -> Result<u64> {
        Ok(self.cursor.load(Ordering::SeqCst))
    }
    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let result = if self.fail.load(Ordering::SeqCst) {
            Err(anyhow::anyhow!("source failed"))
        } else {
            let mut source = demo::portfolio()
                .sources
                .remove("solana/DemoMainWallet/Wallet")
                .unwrap();
            source.chain = self.id.clone();
            source.cursor = cursor + self.snapshot_offset;
            source.state_cursor = (self.id != "solana").then_some(cursor + self.snapshot_offset);
            Ok(source)
        };
        vec![(format!("{}/wallet", self.id), result)]
    }
}

async fn wait_until(engine: &mut Engine, predicate: impl Fn(&Portfolio) -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if predicate(&engine.state.borrow()) {
                return;
            }
            engine.state.changed().await.unwrap();
        }
    })
    .await
    .expect("engine did not publish the expected state");
}

#[tokio::test(start_paused = true)]
async fn chains_refresh_independently_and_failed_sources_keep_their_last_value() {
    let make = |id: &str| {
        Arc::new(FakeChain {
            id: id.into(),
            cursor: AtomicU64::new(100),
            reads: AtomicU64::new(0),
            fail: AtomicBool::new(false),
            snapshot_offset: 0,
        })
    };
    let fast = make("chain-a");
    let slow = make("chain-b");
    let runtimes = vec![
        ChainRuntime {
            collection: Default::default(),
            id: "chain-a".into(),
            refresh_every: 2,
            poll_interval: Duration::from_millis(100),
            adapter: fast.clone(),
        },
        ChainRuntime {
            collection: Default::default(),
            id: "chain-b".into(),
            refresh_every: 5,
            poll_interval: Duration::from_millis(100),
            adapter: slow.clone(),
        },
    ];
    let mut engine = Engine::start(runtimes, None).unwrap();
    wait_until(&mut engine, |p| p.sources.len() == 2).await;
    let total = engine.state.borrow().total();
    fast.cursor.store(102, Ordering::SeqCst);
    tokio::time::advance(Duration::from_millis(110)).await;
    wait_until(&mut engine, |p| p.sources["chain-a/wallet"].cursor == 102).await;
    assert_eq!(fast.reads.load(Ordering::SeqCst), 2);
    assert_eq!(slow.reads.load(Ordering::SeqCst), 1);
    slow.cursor.store(105, Ordering::SeqCst);
    tokio::time::advance(Duration::from_millis(110)).await;
    wait_until(&mut engine, |p| p.sources["chain-b/wallet"].cursor == 105).await;
    fast.fail.store(true, Ordering::SeqCst);
    engine.refresh_now();
    wait_until(&mut engine, |p| p.errors.contains_key("chain-a/wallet")).await;
    assert_eq!(engine.state.borrow().total(), total);
    assert_eq!(engine.state.borrow().sources["chain-a/wallet"].cursor, 102);
}

#[test]
fn tui_renders_at_normal_and_small_sizes_and_exposes_full_mints() {
    let state = demo::portfolio();
    for (width, cursor) in [(1, 1), (69, 22), (70, 23), (80, 24), (140, 42)] {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, cursor)).unwrap();
        let mut view = View::default();
        view.move_selection(true, &state, &TokenFilter::default());
        terminal
            .draw(|f| {
                ui::draw(
                    f,
                    &state,
                    &mut view,
                    &TokenFilter::default(),
                    &Default::default(),
                    true,
                )
            })
            .unwrap();
        if width == 140 {
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>();
            assert!(text.contains("$45245.00"));
            assert!(text.contains("SOL · Wallet"));
            assert!(text.contains("Multiply"));
            assert!(text.contains("1 hidden"));

            view.details_scroll = 4;
            terminal
                .draw(|f| {
                    ui::draw(
                        f,
                        &state,
                        &mut view,
                        &TokenFilter::default(),
                        &Default::default(),
                        true,
                    )
                })
                .unwrap();
            let notes: String = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(notes.contains(SOL_MINT));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn next_refresh_is_scheduled_from_the_returned_snapshot_slot() {
    for id in ["chain", "solana"] {
        let adapter = Arc::new(FakeChain {
            id: id.into(),
            cursor: AtomicU64::new(100),
            reads: AtomicU64::new(0),
            fail: AtomicBool::new(false),
            snapshot_offset: 5,
        });
        let mut engine = Engine::start(
            vec![ChainRuntime {
                collection: Default::default(),
                id: id.into(),
                refresh_every: 20,
                poll_interval: Duration::from_millis(100),
                adapter: adapter.clone(),
            }],
            None,
        )
        .unwrap();
        wait_until(&mut engine, |p| {
            p.sources.values().any(|source| source.cursor == 105)
        })
        .await;
        assert_eq!(
            engine.state.borrow().chains[id].next_refresh_cursor,
            Some(125)
        );
        adapter.cursor.store(124, Ordering::SeqCst);
        tokio::time::advance(Duration::from_millis(110)).await;
        wait_until(&mut engine, |p| p.chains[id].cursor == Some(124)).await;
        assert_eq!(adapter.reads.load(Ordering::SeqCst), 1);
        adapter.cursor.store(125, Ordering::SeqCst);
        tokio::time::advance(Duration::from_millis(110)).await;
        wait_until(&mut engine, |p| {
            p.sources.values().any(|source| source.cursor == 130)
        })
        .await;
        assert_eq!(adapter.reads.load(Ordering::SeqCst), 2);
        assert_eq!(
            engine.state.borrow().chains[id].next_refresh_cursor,
            Some(150)
        );
    }
}
#[test]
fn normalized_positions_from_other_chains_render_without_a_solana_specific_ui() {
    let mut state = demo::portfolio();
    let mut other = state.sources["solana/DemoMainWallet/Kamino"].clone();
    other.chain = "ethereum".into();
    other.source = "ExampleProtocol".into();
    other.label = "EVM".into();
    state
        .sources
        .insert("ethereum/example/protocol".into(), other);
    state.chains.insert("ethereum".into(), Default::default());
    let mut view = View {
        chain: Some("ethereum".into()),
        focus: crypto_portfolio_tui::ui::Focus::Protocol,
        ..Default::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 42)).unwrap();
    terminal
        .draw(|frame| {
            ui::draw(
                frame,
                &state,
                &mut view,
                &TokenFilter::default(),
                &Default::default(),
                false,
            )
        })
        .unwrap();
    let text = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(text.contains("ethereum/EVM"));
    assert!(text.contains("ExampleProtocol/Lending"));
    let output = serde_json::to_value(state.output()).unwrap();
    assert_eq!(output["priced_net_worth_usd"], "64245.00");
    assert_eq!(output["unpriced_positions"], 0);
    assert_eq!(output["unverified_positions"], 1);
    assert_eq!(output["partial"], false);
}

#[test]
fn registry_does_not_confuse_symbols_with_mints_or_trust_suspicious_entries() {
    use crypto_portfolio_tui::{chains::solana::jupiter::trust, model::TokenTrust};
    let legit = bs58::encode([1; 32]).into_string();
    let suspicious = bs58::encode([2; 32]).into_string();
    let impostor = bs58::encode([3; 32]).into_string();
    let registry = Registry::parse(&json!([
        {"id":legit,"symbol":"USDC","isVerified":true},
        {"id":suspicious,"symbol":"USDC","isVerified":true,"audit":{"isSus":false}},
        {"id":impostor,"symbol":"USDC","isVerified":false}
    ]))
    .unwrap();
    let mut filter = TokenFilter::default();
    assert_eq!(
        trust(&legit, Some(&registry), &filter),
        TokenTrust::Verified
    );
    assert_eq!(
        trust(&suspicious, Some(&registry), &filter),
        TokenTrust::Suspicious
    );
    assert_eq!(
        trust(&impostor, Some(&registry), &filter),
        TokenTrust::Unverified
    );
    filter.include.push(impostor.clone());
    assert_eq!(
        trust(&impostor, Some(&registry), &filter),
        TokenTrust::Unverified
    );
    filter.allow.push(impostor.clone());
    assert_eq!(
        trust(&impostor, Some(&registry), &filter),
        TokenTrust::UserAllowed
    );
    assert_eq!(trust(SOL_MINT, None, &filter), TokenTrust::Native);
    let mut state = demo::portfolio();
    let unknown = state
        .sources
        .get_mut("solana/DemoMainWallet/Wallet")
        .unwrap()
        .positions
        .iter_mut()
        .find(|p| p.trust == Some(TokenTrust::Unverified))
        .unwrap();
    unknown.net_usd = Some(Decimal::from(999_999_999));
    assert_eq!(state.total(), Decimal::from(45245));
}
