#[path = "support/thru.rs"]
mod common;
#[path = "support/thru_defi.rs"]
mod fixture;
use common::{derived, mint, other_mint, proto, wallet, wallet2};
use crypto_portfolio_tui::{
    chains::thru::{Thru, addresses},
    config::ChainSettings,
    model::{Portfolio, TokenTrust},
    tracker::ChainAdapter,
};
use fixture::*;
use prost::Message;
use rust_decimal::Decimal;
use std::sync::atomic::Ordering;

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

#[tokio::test]
async fn configured_markets_work_without_account_listing_and_catalog_failure_keeps_them() {
    for discover in [false, true] {
        let f = DefiFixture::new().await;
        f.change(&clob(), |spec| spec.data[0] = 2);
        let mut config = f.config();
        let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
            panic!()
        };
        chain.protocols.discover_markets = discover;
        chain.protocols.clob_markets = vec![clob()];
        chain.protocols.amm_pools = vec![pool()];
        let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
        if discover {
            f.fault(Some("catalog-error"));
        }
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("thru", adapter.read_sources(300).await),
            "{:?}",
            p.errors
        );
        assert_eq!(p.sources.len(), 6);
        assert_eq!(f.state.lists.load(Ordering::SeqCst), usize::from(discover));
        let notes = &source(&p, &wallet(), "Wallet").notices;
        assert!(notes.iter().any(|note| note.contains(if discover {
            "discovery incomplete"
        } else {
            "coverage incomplete"
        })));
        assert_eq!(
            source(&p, &wallet(), "Thru AMM").positions[0].amount,
            Some(dec("1.5"))
        );
    }
}

#[test]
fn protocol_defaults_and_inventory_validation_are_explicit_and_bounded() {
    let defaults = crypto_portfolio_tui::config::ThruProtocolConfig::default();
    assert!(defaults.clob && defaults.amm && !defaults.discover_markets);
    assert!(defaults.clob_markets.is_empty());
    assert!(defaults.amm_pools.is_empty());
    for key in [addresses::CLOB_PROGRAM, addresses::AMM_PROGRAM] {
        assert!(addresses::decode(key).is_ok(), "{key}");
    }
    let text = format!(
        "[[wallets]]\nlabel='fixture'\naddress='{}'\nchains=['thru']\n[chains.thru.protocols]\n",
        wallet()
    );
    assert!(
        toml::from_str::<crypto_portfolio_tui::config::Config>(&format!(
            "{text}perps=true\nperps_markets=[]"
        ))
        .is_ok()
    );
    let retired = toml::from_str::<crypto_portfolio_tui::config::Config>(&format!(
        "{text}perps_markets=['{}']",
        clob()
    ))
    .err()
    .unwrap();
    assert!(retired.to_string().contains("Thru perps has been retired"));
    for settings in [
        "max_accounts=0",
        "max_accounts=1025",
        "clob_markets=['invalid']",
        "amm_pools=['invalid']",
    ] {
        let config: crypto_portfolio_tui::config::Config =
            toml::from_str(&format!("{text}{settings}")).unwrap();
        let ChainSettings::Thru(chain) = &config.chains["thru"] else {
            panic!()
        };
        assert!(
            Thru::new(chain.clone(), config.tokens).is_err(),
            "{settings}"
        );
    }
    let config: crypto_portfolio_tui::config::Config =
        toml::from_str(&format!("{text}clob_markets=['{0}','{0}']", clob())).unwrap();
    let ChainSettings::Thru(chain) = &config.chains["thru"] else {
        panic!()
    };
    assert!(Thru::new(chain.clone(), config.tokens).is_err());
    let config: crypto_portfolio_tui::config::Config = toml::from_str(&format!(
        "{text}max_accounts=1\nclob_markets=['{}']\namm_pools=['{}']",
        clob(),
        pool()
    ))
    .unwrap();
    let ChainSettings::Thru(chain) = &config.chains["thru"] else {
        panic!()
    };
    assert!(Thru::new(chain.clone(), config.tokens).is_err());
}
fn source<'a>(
    p: &'a Portfolio,
    wallet: &str,
    kind: &str,
) -> &'a crypto_portfolio_tui::model::SourceSnapshot {
    &p.sources[&format!("thru/{wallet}/{kind}")]
}

fn account_batches(f: &DefiFixture) -> Vec<proto::BatchRequest> {
    f.state
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, _)| method == "BatchGetRawAccounts")
        .map(|(_, body)| proto::BatchRequest::decode(body.as_slice()).unwrap())
        .collect()
}

#[tokio::test]
async fn tagged_amm_pool_preserves_lp_accounting_and_rejects_unknown_tags() {
    let f = DefiFixture::new().await;
    f.change(&pool(), |spec| spec.data.insert(0, 1));
    let adapter = f.adapter();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    assert_eq!(
        source(&p, &wallet(), "Thru AMM").positions[0].amount,
        Some(dec("1.5"))
    );
    f.change(&pool(), |spec| spec.data[0] = 2);
    assert!(!p.apply_batch("thru", adapter.read_sources(301).await));
    assert_eq!(source(&p, &wallet(), "Thru AMM").cursor, 300);
}

#[tokio::test]
async fn four_wallets_and_eight_mints_share_two_rounds_without_repeating_missing_accounts() {
    let f = DefiFixture::new().await;
    let mut config = f.config();
    let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
        panic!()
    };
    chain.account_batch_size = 64;
    chain.protocols.discover_markets = false;
    chain.protocols.clob_markets = vec![clob()];
    chain.protocols.amm_pools = vec![pool()];
    for n in [0xc1, 0xc2] {
        chain.wallets.push(crypto_portfolio_tui::config::Wallet {
            label: "Additional fixture wallet".into(),
            address: addr(n),
        });
    }
    chain
        .tokens
        .extra
        .extend([0xd1, 0xd2, 0xd3, 0xd4].map(addr));
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    let slot = adapter.head().await.unwrap();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("thru", adapter.read_sources(slot).await),
        "{:?}",
        p.errors
    );
    let batches = account_batches(&f);
    assert_eq!(
        batches.len(),
        2,
        "independent reads failed to share their ready round"
    );
    let mut seen = std::collections::BTreeSet::new();
    for batch in &batches {
        assert_eq!(batch.version_context.as_ref().unwrap().slot, Some(slot));
        assert!(batch.items.len() <= 65);
        for item in &batch.items {
            let key = addresses::encode(
                &item
                    .address
                    .as_ref()
                    .unwrap()
                    .value
                    .clone()
                    .try_into()
                    .unwrap(),
            );
            if key != addresses::TOKEN_PROGRAM {
                assert!(seen.insert(key.clone()), "duplicate snapshot read: {key}");
            }
        }
    }
    let methods = f
        .state
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|(method, _)| method.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        methods.len(),
        6,
        "startup should use chain identity, height, two block guards and two account rounds"
    );
    assert_eq!(f.state.lists.load(Ordering::SeqCst), 0);
    assert_eq!(
        source(&p, &wallet(), "Thru AMM").positions[0].amount,
        Some(dec("1.5"))
    );
}

#[tokio::test]
async fn absent_accounts_are_reused_only_within_their_snapshot_and_new_balances_appear_next_slot() {
    let f = DefiFixture::new().await;
    let missing = derived(&wallet(), &lp());
    let mut spec = f.state.accounts.lock().unwrap().remove(&missing).unwrap();
    let adapter = f.adapter();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    assert_eq!(
        source(&p, &wallet(), "Thru AMM").positions[0].amount,
        Some(dec("0.5"))
    );
    u64_set(&mut spec.data, 65, 800_000);
    f.state
        .accounts
        .lock()
        .unwrap()
        .insert(missing.clone(), spec);
    assert!(p.apply_batch("thru", adapter.read_sources(301).await));
    assert_eq!(
        source(&p, &wallet(), "Thru AMM").positions[0].amount,
        Some(dec("1.3"))
    );
    let reads = account_batches(&f)
        .into_iter()
        .filter(|batch| {
            batch.items.iter().any(|item| {
                item.address.as_ref().unwrap().value == addresses::decode(&missing).unwrap()
            })
        })
        .count();
    assert_eq!(
        reads, 2,
        "a missing account should be queried once at each new slot"
    );
}

#[tokio::test]
async fn ready_rounds_respect_each_configured_count_limit_and_preserve_the_same_claims() {
    for limit in [2, 4, 64] {
        let f = DefiFixture::new().await;
        let mut config = f.config();
        let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
            panic!()
        };
        chain.account_batch_size = limit;
        let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
        let mut p = Portfolio::default();
        assert!(
            p.apply_batch("thru", adapter.read_sources(300).await),
            "limit {limit}: {:?}",
            p.errors
        );
        for batch in account_batches(&f) {
            assert!(batch.items.len() <= limit + 1);
        }
        assert_eq!(
            source(&p, &wallet(), "Thru AMM").positions[0].amount,
            Some(dec("1.5"))
        );
        assert_eq!(p.sources.len(), 6);
    }
}

#[tokio::test]
async fn mint_revealed_by_a_vault_gets_one_final_read_and_missing_metadata_retains_prior_state() {
    let f = DefiFixture::new().await;
    let new_mint = addr(0xee);
    f.change(&addr(0x85), |spec| key_set(&mut spec.data, 1, &new_mint));
    f.state.accounts.lock().unwrap().insert(
        new_mint.clone(),
        Spec {
            owner: addresses::TOKEN_PROGRAM.into(),
            data: common::mint_data(6, "NEW"),
            flags: 0,
            balance: 0,
        },
    );
    let adapter = f.adapter();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("thru", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(account_batches(&f).len(), 3);
    let position = source(&p, &wallet(), "Thru CLOB")
        .positions
        .iter()
        .find(|position| position.mint.as_ref() == Some(&new_mint))
        .unwrap();
    assert_eq!(position.amount, Some(dec("4")));
    assert_eq!(position.trust, Some(TokenTrust::Unverified));
    let previous = serde_json::to_value(&p.sources).unwrap();
    f.state.accounts.lock().unwrap().remove(&new_mint);
    assert!(!p.apply_batch("thru", adapter.read_sources(301).await));
    assert_eq!(serde_json::to_value(&p.sources).unwrap(), previous);
}

#[tokio::test]
async fn learned_size_hints_partition_later_rounds_without_caching_values() {
    let f = DefiFixture::new().await;
    for key in [addresses::CLOB_PROGRAM, addresses::AMM_PROGRAM] {
        f.change(key, |spec| spec.data = vec![1; 2300 * 1024]);
    }
    let adapter = f.adapter();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("thru", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let initial = account_batches(&f).len();
    assert_eq!(initial, 2);
    f.change(&clob(), |spec| u64_set(&mut spec.data, 384 + 32, 3_000_000));
    assert!(
        p.apply_batch("thru", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert_eq!(
        account_batches(&f).len() - initial,
        3,
        "learned payload sizes should split the initial round"
    );
    assert_eq!(
        source(&p, &wallet(), "Thru CLOB")
            .positions
            .iter()
            .find(|position| position.mint.as_ref() == Some(&other_mint()))
            .unwrap()
            .amount,
        Some(dec("5"))
    );
}

#[tokio::test]
async fn response_growth_splits_only_oversized_batches_and_a_single_oversized_account_retains_prior_state()
 {
    let f = DefiFixture::new().await;
    let adapter = f.adapter();
    let mut p = Portfolio::default();
    f.change(addresses::CLOB_PROGRAM, |spec| {
        spec.data = vec![1; 5 * 1024 * 1024]
    });
    f.change(addresses::AMM_PROGRAM, |spec| {
        spec.data = vec![1; 4 * 1024 * 1024]
    });
    assert!(
        p.apply_batch("thru", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert!(
        account_batches(&f).len() > 2,
        "actual growth must split an oversized combined reply"
    );
    let previous = serde_json::to_value(&p.sources).unwrap();
    f.change(addresses::CLOB_PROGRAM, |spec| {
        spec.data = vec![1; 9 * 1024 * 1024]
    });
    assert!(!p.apply_batch("thru", adapter.read_sources(301).await));
    assert!(p.errors.values().any(|error| error.contains("oversized")));
    assert_eq!(serde_json::to_value(&p.sources).unwrap(), previous);
}

#[tokio::test]
async fn throttling_retries_the_same_combined_batch_without_splitting_or_publishing_partial_state()
{
    let f = DefiFixture::new().await;
    let adapter = f.adapter();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    let previous = serde_json::to_value(&p.sources).unwrap();
    let count = account_batches(&f).len();
    f.fault(Some("batch-throttle"));
    assert!(!p.apply_batch("thru", adapter.read_sources(301).await));
    let batches = account_batches(&f);
    assert_eq!(batches.len() - count, 3);
    assert_eq!(batches[count], batches[count + 1]);
    assert_eq!(batches[count + 1], batches[count + 2]);
    assert_eq!(serde_json::to_value(&p.sources).unwrap(), previous);
}

#[tokio::test]
async fn shared_catalog_collects_spot_escrow_and_lp_receipts_at_one_slot() {
    let f = DefiFixture::new().await;
    f.change(&clob(), |spec| spec.data[0] = 2);
    let adapter = f.adapter();
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("thru", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.sources.len(), 6);
    let spot = source(&p, &wallet(), "Thru CLOB");
    let base = spot
        .positions
        .iter()
        .find(|position| position.mint.as_ref() == Some(&other_mint()))
        .unwrap();
    assert_eq!(base.amount, Some(dec("4")));
    assert_eq!(
        base.components
            .iter()
            .find(|c| c.kind == "order_escrow")
            .unwrap()
            .amount,
        dec("2")
    );
    let quote = spot
        .positions
        .iter()
        .find(|position| position.mint.as_ref() == Some(&mint()))
        .unwrap();
    assert_eq!(quote.amount, Some(dec("9")));
    assert_eq!(
        quote
            .components
            .iter()
            .find(|c| c.kind == "order_escrow")
            .unwrap()
            .amount,
        dec("6")
    );
    assert_eq!(
        source(&p, &wallet(), "Thru AMM").positions[0].amount,
        Some(dec("1.5"))
    );
    assert_eq!(
        source(&p, &wallet2(), "Thru AMM").positions[0].amount,
        Some(dec("0.25"))
    );
    assert!(
        source(&p, &wallet(), "Wallet")
            .positions
            .iter()
            .all(|position| position.mint.as_ref() != Some(&lp()))
    );
    assert_eq!(p.unpriced(), 8);
    assert_eq!(p.total(), Decimal::ZERO);
    assert!(p.incomplete());
    for snapshot in p.sources.values() {
        assert_eq!(snapshot.state_cursor, Some(300));
        for position in &snapshot.positions {
            assert!(
                position.net_usd.is_none()
                    && position.price_usd.is_none()
                    && position.assets_usd.is_none()
            );
            assert!(
                position
                    .components
                    .iter()
                    .all(|component| component.value_usd.is_none())
            );
        }
    }
    f.change(&clob(), |spec| u64_set(&mut spec.data, 384 + 32, 3_000_000));
    assert!(
        p.apply_batch("thru", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert_eq!(
        source(&p, &wallet(), "Thru CLOB")
            .positions
            .iter()
            .find(|position| position.mint.as_ref() == Some(&other_mint()))
            .unwrap()
            .amount,
        Some(dec("5"))
    );
    assert_eq!(
        f.state.lists.load(Ordering::SeqCst),
        2,
        "catalog should only load once"
    );
    let requests = f.state.requests.lock().unwrap();
    for market in [clob(), pool()] {
        let reads = requests
            .iter()
            .filter(|(method, body)| {
                method == "BatchGetRawAccounts"
                    && proto::BatchRequest::decode(body.as_slice())
                        .unwrap()
                        .items
                        .iter()
                        .any(|item| {
                            item.address.as_ref().unwrap().value
                                == addresses::decode(&market).unwrap()
                        })
            })
            .count();
        assert_eq!(
            reads, 2,
            "market arena should be shared across wallets per refresh"
        );
    }
    for (method, body) in requests
        .iter()
        .filter(|(method, _)| method == "BatchGetRawAccounts")
    {
        let _ = method;
        let request = proto::BatchRequest::decode(body.as_slice()).unwrap();
        assert!(matches!(
            request.version_context.unwrap().slot,
            Some(300 | 301)
        ));
        assert!(
            request
                .items
                .iter()
                .any(|item| item.address.as_ref().unwrap().value
                    == addresses::decode(addresses::TOKEN_PROGRAM).unwrap())
        );
    }
}

#[tokio::test]
async fn selected_wallet_reuses_identities_and_reads_no_other_wallet_receipts() {
    let f = DefiFixture::new().await;
    let adapter = f.adapter();
    let selected = adapter.for_wallet(&wallet2()).unwrap();
    let mut p = Portfolio::default();
    assert!(
        p.apply_scoped_batch("thru", Some(&wallet2()), selected.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.sources.len(), 3);
    assert!(p.sources.values().all(|source| source.wallet == wallet2()));
    let requests = f.state.requests.lock().unwrap();
    for (_, body) in requests
        .iter()
        .filter(|(method, _)| method == "BatchGetRawAccounts")
    {
        let q = proto::BatchRequest::decode(body.as_slice()).unwrap();
        for item in q.items {
            let key = item.address.unwrap().value;
            assert_ne!(key, addresses::decode(&wallet()).unwrap());
            assert_ne!(key, addresses::decode(&derived(&wallet(), &lp())).unwrap());
        }
    }
}

#[tokio::test]
async fn discovery_failure_is_explicit_retries_and_does_not_block_wallet_balances() {
    let f = DefiFixture::new().await;
    let adapter = f.adapter();
    f.fault(Some("catalog-error"));
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("thru", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.sources.len(), 2);
    assert!(
        source(&p, &wallet(), "Wallet")
            .notices
            .iter()
            .any(|notice| notice.contains("DeFi discovery incomplete"))
    );
    assert!(
        source(&p, &wallet(), "Wallet")
            .positions
            .iter()
            .any(|position| position.mint.as_ref() == Some(&lp()))
    );
    f.fault(None);
    assert!(
        p.apply_batch("thru", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert_eq!(p.sources.len(), 6);
    assert!(source(&p, &wallet(), "Wallet").notices.is_empty());
    assert_eq!(f.state.lists.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn disabled_protocols_make_no_catalog_or_program_reads_and_keep_wallet_receipts() {
    let f = DefiFixture::new().await;
    let mut config = f.config();
    let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
        panic!()
    };
    chain.protocols.clob = false;
    chain.protocols.amm = false;
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    assert_eq!(p.sources.len(), 2);
    assert_eq!(f.state.lists.load(Ordering::SeqCst), 0);
    assert!(
        source(&p, &wallet(), "Wallet")
            .positions
            .iter()
            .any(|position| position.mint.as_ref() == Some(&lp()))
    );
}

#[tokio::test]
async fn unsupported_display_precision_stays_unknown_and_unlisted_lp_owner_changes_fail() {
    let f = DefiFixture::new().await;
    let mut config = f.config();
    let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
        panic!()
    };
    chain.tokens.extra.retain(|mint| mint != &lp());
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    f.change(&lp(), |s| s.data[1] = 29);
    let mut p = Portfolio::default();
    assert!(
        p.apply_batch("thru", adapter.read_sources(300).await),
        "{:?}",
        p.errors
    );
    let position = &source(&p, &wallet(), "Thru AMM").positions[0];
    assert!(position.amount.is_none());
    assert!(
        position
            .valuation_error
            .as_ref()
            .unwrap()
            .contains("precision")
    );
    let previous = serde_json::to_value(&p.sources).unwrap();
    f.change(&derived(&wallet(), &lp()), |s| {
        key_set(&mut s.data, 33, &wallet2())
    });
    assert!(!p.apply_batch("thru", adapter.read_sources(301).await));
    assert_eq!(serde_json::to_value(&p.sources).unwrap(), previous);
}

#[tokio::test]
async fn invalid_protocol_responses_retain_every_prior_source_and_original_freshness() {
    let f = DefiFixture::new().await;
    let adapter = f.adapter();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    let before = serde_json::to_value(&p.sources).unwrap();
    for fault in ["missing-market", "future-version", "reorg"] {
        f.fault(Some(fault));
        assert!(
            !p.apply_batch("thru", adapter.read_sources(301).await),
            "accepted {fault}"
        );
        assert_eq!(serde_json::to_value(&p.sources).unwrap(), before, "{fault}");
        f.fault(None);
    }
    let baseline = f.state.accounts.lock().unwrap().clone();
    for case in 0..10 {
        match case {
            0 => f.change(&clob(), |s| s.owner = addresses::TOKEN_PROGRAM.into()),
            1 => f.change(&clob(), |s| {
                s.data.pop();
            }),
            2 => f.change(&addr(0x85), |s| key_set(&mut s.data, 33, &wallet())),
            3 => f.change(&addr(0x82), |s| u64_set(&mut s.data, 72, 1 | (2 << 40))),
            4 => f.change(&addr(0x82), |s| u64_set(&mut s.data, 72, 2 | (3 << 40))),
            5 => f.change(&addr(0x83), |s| u32_set(&mut s.data, 20, 1)),
            6 => f.change(&addr(0x86), |s| u64_set(&mut s.data, 65, 1)),
            7 => f.change(&pool(), |s| s.data[9] = 31),
            8 => f.change(&lp(), |s| key_set(&mut s.data, 42, &wallet())),
            9 => f.change(&addr(0xa0), |s| key_set(&mut s.data, 1, &lp())),
            _ => unreachable!(),
        }
        assert!(
            !p.apply_batch("thru", adapter.read_sources(301).await),
            "accepted case {case}"
        );
        assert_eq!(
            serde_json::to_value(&p.sources).unwrap(),
            before,
            "case {case}"
        );
        *f.state.accounts.lock().unwrap() = baseline.clone();
    }
}

#[tokio::test]
async fn protocol_tokens_preserve_ignore_and_acceptance_rules() {
    let f = DefiFixture::new().await;
    let mut config = f.config();
    config.tokens.ignore.push(mint());
    let ChainSettings::Thru(chain) = &config.chains["thru"] else {
        panic!()
    };
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    assert!(
        source(&p, &wallet(), "Thru CLOB")
            .positions
            .iter()
            .find(|position| position.mint.as_ref() == Some(&mint()))
            .unwrap()
            .ignored
    );
    assert_eq!(
        source(&p, &wallet(), "Thru AMM").positions[0].trust,
        Some(TokenTrust::UserAllowed)
    );
    let mut config = f.config();
    config.tokens.allow.clear();
    let ChainSettings::Thru(chain) = config.chains.get_mut("thru").unwrap() else {
        panic!()
    };
    chain.tokens.extra.clear();
    let adapter = Thru::new(chain.clone(), config.tokens).unwrap();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    assert_eq!(
        source(&p, &wallet(), "Thru AMM").positions[0].trust,
        Some(TokenTrust::Unverified)
    );
    assert!(p.unverified() > 0);
}

#[tokio::test]
async fn removed_seats_and_transferred_custom_receipts_disappear_from_the_correct_wallet() {
    let f = DefiFixture::new().await;
    let adapter = f.adapter();
    let mut p = Portfolio::default();
    assert!(p.apply_batch("thru", adapter.read_sources(300).await));
    f.change(&clob(), |s| s.data[384..448].fill(0));
    f.change(&lp_custom(), |s| key_set(&mut s.data, 33, &wallet2()));
    assert!(
        p.apply_batch("thru", adapter.read_sources(301).await),
        "{:?}",
        p.errors
    );
    assert!(
        !p.sources
            .contains_key(&format!("thru/{}/Thru CLOB", wallet()))
    );
    assert_eq!(
        source(&p, &wallet(), "Thru AMM").positions[0].amount,
        Some(dec("1"))
    );
    assert_eq!(
        source(&p, &wallet2(), "Thru AMM").positions[0].amount,
        Some(dec("0.75"))
    );
}
