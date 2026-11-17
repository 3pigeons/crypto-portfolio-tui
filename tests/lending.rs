use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_portfolio_tui::{
    chains::solana::{
        Solana, TOKEN_PROGRAM,
        jupiter::{Price, Prices, Registry},
        protocols::{
            lending::{
                CLOCK, LendingPlan,
                juplend::{self, BORROW, EARN, LIQUIDITY, REWARDS},
                project0,
            },
            lp::accounts::{discriminator, key_bytes, pda},
        },
    },
    config::{ChainConfig, LendingConfig, LiquidityConfig, TokenFilter, Wallet},
    model::{Portfolio, SourceSnapshot},
    tracker::ChainAdapter,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

const NOW: u64 = 1_800_000_000;
const YEAR: u64 = 31_536_000;
const EX: u64 = 1_000_000_000_000;
const Q: u128 = 1 << 48;
const SYSVAR: &str = "Sysvar1111111111111111111111111111111111111";
type Accounts = BTreeMap<String, Value>;
fn key(n: u8) -> String {
    bs58::encode([n; 32]).into_string()
}
fn config(url: String) -> ChainConfig {
    ChainConfig {
        rpc_url: url,
        rpc_url_env: None,
        rpc: Default::default(),
        refresh_every_slots: 20,
        poll_interval_ms: 1000,
        commitment: "confirmed".into(),
        kamino: false,
        native_stake: false,
        jup_staking: false,
        liquidity: LiquidityConfig {
            enabled: false,
            ..Default::default()
        },
        lending: LendingConfig {
            save: false,
            ..Default::default()
        },
        jupiter: crypto_portfolio_tui::config::JupiterConfig {
            nav_fallback: false,
            ..Default::default()
        },
        wallets: vec![Wallet {
            label: "Test".into(),
            address: key(42),
        }],
    }
}
fn adapter() -> Solana {
    Solana::new(config("https://example.com".into()), TokenFilter::default()).unwrap()
}
fn put(b: &mut [u8], at: usize, v: &[u8]) {
    b[at..at + v.len()].copy_from_slice(v)
}
fn u16_at(b: &mut [u8], at: usize, n: u16) {
    put(b, at, &n.to_le_bytes())
}
fn u32_at(b: &mut [u8], at: usize, n: u32) {
    put(b, at, &n.to_le_bytes())
}
fn u64_at(b: &mut [u8], at: usize, n: u64) {
    put(b, at, &n.to_le_bytes())
}
fn i32_at(b: &mut [u8], at: usize, n: i32) {
    put(b, at, &n.to_le_bytes())
}
fn u128_at(b: &mut [u8], at: usize, n: u128) {
    put(b, at, &n.to_le_bytes())
}
fn pk(b: &mut [u8], at: usize, k: &str) {
    put(b, at, &key_bytes(k).unwrap())
}
fn bytes(name: &str, size: usize) -> Vec<u8> {
    let mut b = vec![0; size];
    put(&mut b, 0, &discriminator(name));
    b
}
fn account(program: &str, data: Vec<u8>) -> Value {
    json!({"owner":program,"data":[STANDARD.encode(data),"base64"]})
}
fn edit(a: &mut Value, change: impl FnOnce(&mut [u8])) {
    let mut b = STANDARD.decode(a["data"][0].as_str().unwrap()).unwrap();
    change(&mut b);
    a["data"][0] = json!(STANDARD.encode(b));
}
fn mint(decimals: u8, supply: u64, authority: Option<&str>) -> Value {
    json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"mint","info":{"decimals":decimals,"supply":supply.to_string(),"mintAuthority":authority}}}})
}
fn token(mint: &str, owner: &str, amount: u64, decimals: u8) -> Value {
    json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"account","info":{"mint":mint,"owner":owner,"tokenAmount":{"amount":amount.to_string(),"decimals":decimals}}}}})
}
fn clock() -> Value {
    let mut b = vec![0; 40];
    u64_at(&mut b, 0, 300);
    u64_at(&mut b, 32, NOW);
    account(SYSVAR, b)
}
fn registry(extra: &[String]) -> Registry {
    let mut rows = vec![
        json!({"id":key(1),"symbol":"A","isVerified":true}),
        json!({"id":key(2),"symbol":"B","isVerified":true}),
    ];
    rows.extend(
        extra
            .iter()
            .map(|m| json!({"id":m,"symbol":"RECEIPT","isVerified":true})),
    );
    Registry::parse(&json!(rows)).unwrap()
}
fn prices() -> Prices {
    Prices::from([
        (
            key(1),
            Price {
                provenance: None,
                usd: Decimal::from(2),
                block_id: 300,
            },
        ),
        (
            key(2),
            Price {
                provenance: None,
                usd: Decimal::ONE,
                block_id: 300,
            },
        ),
    ])
}
fn reserve(mint: &str, interest: bool) -> Value {
    let mut b = bytes("TokenReserve", 192);
    pk(&mut b, 8, mint);
    pk(&mut b, 40, &key(88));
    u16_at(&mut b, 72, if interest { 1000 } else { 0 });
    u16_at(&mut b, 74, 1000);
    u16_at(&mut b, 76, 8000);
    u64_at(&mut b, 78, NOW - YEAR / 2);
    u64_at(&mut b, 86, EX);
    u64_at(&mut b, 94, EX);
    u64_at(&mut b, 104, 10000);
    u64_at(&mut b, 120, 8000);
    account(LIQUIDITY, b)
}

struct Fixture {
    accounts: Accounts,
    plan: LendingPlan,
}
impl Fixture {
    fn earn() -> Self {
        let receipt = pda(EARN, &[b"f_token_mint", &key_bytes(&key(1)).unwrap()]).unwrap();
        let address = pda(
            EARN,
            &[
                b"lending",
                &key_bytes(&key(1)).unwrap(),
                &key_bytes(&receipt).unwrap(),
            ],
        )
        .unwrap();
        let reserve_address = juplend::reserve_key(&key(1)).unwrap();
        let rewards = key(90);
        let mut b = bytes("Lending", 196);
        pk(&mut b, 8, &key(1));
        pk(&mut b, 40, &receipt);
        b[74] = 6;
        pk(&mut b, 75, &rewards);
        u64_at(&mut b, 107, EX);
        u64_at(&mut b, 115, EX * 11 / 10);
        u64_at(&mut b, 123, NOW - YEAR / 2);
        pk(&mut b, 131, &reserve_address);
        let mut rate = bytes("LendingRewardsRateModel", 89);
        pk(&mut rate, 8, &key(1));
        u64_at(&mut rate, 40, 1);
        u64_at(&mut rate, 48, YEAR);
        u64_at(&mut rate, 56, NOW - YEAR / 2);
        u64_at(&mut rate, 64, 110_000_000);
        let admin = pda(EARN, &[b"lending_admin"]).unwrap();
        Self {
            accounts: BTreeMap::from([
                (
                    key(42),
                    json!({"lamports":0,"owner":"11111111111111111111111111111111"}),
                ),
                (key(1), mint(6, 10_000_000_000, None)),
                (receipt.clone(), mint(6, 1_000_000_000, Some(&admin))),
                (address.clone(), account(EARN, b)),
                (reserve_address, reserve(&key(1), true)),
                (rewards, account(REWARDS, rate)),
                (key(12), token(&receipt, &key(42), 10_000_000, 6)),
                (CLOCK.into(), clock()),
            ]),
            plan: LendingPlan::JupEarn { address, receipt },
        }
    }
    fn borrow() -> Self {
        let id = 7u16;
        let position = 3u32;
        let address = pda(
            BORROW,
            &[b"position", &id.to_le_bytes(), &position.to_le_bytes()],
        )
        .unwrap();
        let receipt = pda(
            BORROW,
            &[b"position_mint", &id.to_le_bytes(), &position.to_le_bytes()],
        )
        .unwrap();
        let mut pos = bytes("Position", 71);
        u16_at(&mut pos, 8, id);
        u32_at(&mut pos, 10, position);
        pk(&mut pos, 14, &receipt);
        i32_at(&mut pos, 47, 0);
        u32_at(&mut pos, 51, 1);
        // Borrow vault state stores 100 tokens in normalized nine-decimal units,
        // even though both underlying fixture mints have six decimals.
        u64_at(&mut pos, 55, 100_000_000_000);
        u64_at(&mut pos, 63, 2);
        let mut cfg = bytes("VaultConfig", 219);
        u16_at(&mut cfg, 8, id);
        u16_at(&mut cfg, 14, 800);
        u16_at(&mut cfg, 16, 900);
        cfg[25] = 1;
        pk(&mut cfg, 90, LIQUIDITY);
        pk(&mut cfg, 154, &key(1));
        pk(&mut cfg, 186, &key(2));
        let mut state = bytes("VaultState", 127);
        u16_at(&mut state, 8, id);
        for at in [83, 91, 99, 107] {
            u64_at(&mut state, at, EX);
        }
        u64_at(&mut state, 119, NOW - YEAR / 2);
        let mut tick = bytes("Tick", 40);
        u16_at(&mut tick, 8, id);
        u32_at(&mut tick, 15, 1);
        let mut metadata = vec![0u8; 65];
        metadata[0] = 4;
        pk(&mut metadata, 1, &pda(BORROW, &[b"vault_admin"]).unwrap());
        pk(&mut metadata, 33, &receipt);
        Self {
            accounts: BTreeMap::from([
                (
                    key(42),
                    json!({"lamports":0,"owner":"11111111111111111111111111111111"}),
                ),
                (key(1), mint(6, 10_000_000_000, None)),
                (key(2), mint(6, 10_000_000_000, None)),
                (receipt.clone(), mint(0, 1, None)),
                (
                    juplend::metadata_key(&receipt).unwrap(),
                    account(juplend::METADATA, metadata),
                ),
                (key(12), token(&receipt, &key(42), 1, 0)),
                (address.clone(), account(BORROW, pos)),
                (
                    juplend::vault_key(b"vault_config", id).unwrap(),
                    account(BORROW, cfg),
                ),
                (
                    juplend::vault_key(b"vault_state", id).unwrap(),
                    account(BORROW, state),
                ),
                (juplend::tick_key(id, 0).unwrap(), account(BORROW, tick)),
                (
                    juplend::reserve_key(&key(1)).unwrap(),
                    reserve(&key(1), false),
                ),
                (
                    juplend::reserve_key(&key(2)).unwrap(),
                    reserve(&key(2), false),
                ),
                (CLOCK.into(), clock()),
            ]),
            plan: LendingPlan::JupBorrow { address, receipt },
        }
    }
    fn project0() -> Self {
        let mut margin = bytes("MarginfiAccount", 2312);
        pk(&mut margin, 8, &key(45));
        pk(&mut margin, 40, &key(42));
        for i in 0..2 {
            let at = 72 + i * 104;
            margin[at] = 1;
            pk(&mut margin, at + 1, &key(47 + i as u8));
            u128_at(
                &mut margin,
                at + if i == 0 { 40 } else { 56 },
                100_000_000 * Q,
            );
            u64_at(&mut margin, at + 88, NOW - YEAR / 2);
        }
        let mut accounts = BTreeMap::from([
            (
                key(42),
                json!({"owner":"11111111111111111111111111111111","lamports":0}),
            ),
            (key(1), mint(6, 10_000_000_000, None)),
            (key(2), mint(6, 10_000_000_000, None)),
            (key(46), account(project0::PROGRAM, margin)),
            (
                key(45),
                account(project0::PROGRAM, bytes("MarginfiGroup", 9256)),
            ),
            (CLOCK.into(), clock()),
        ]);
        for i in 0..2 {
            let mut b = bytes("Bank", 3912);
            pk(&mut b, 8, &key(1 + i));
            b[40] = 6;
            pk(&mut b, 41, &key(45));
            u128_at(&mut b, 80, Q);
            u128_at(&mut b, 96, Q);
            u128_at(&mut b, 272, 1_000_000_000 * Q);
            u128_at(&mut b, 256, 500_000_000 * Q);
            u64_at(&mut b, 288, NOW - YEAR / 2);
            b[544] = 1;
            u32_at(&mut b, 496, u32::MAX / 100);
            u32_at(&mut b, 500, u32::MAX / 100);
            accounts.insert(key(47 + i), account(project0::PROGRAM, b));
        }
        Self {
            accounts,
            plan: LendingPlan::Project0 { address: key(46) },
        }
    }
    fn parse(&self, a: &Solana, r: &Registry) -> anyhow::Result<Vec<SourceSnapshot>> {
        let keys = self.accounts.keys().cloned().collect::<Vec<_>>();
        let result =
            json!({"context":{"slot":300},"value":self.accounts.values().collect::<Vec<_>>()});
        a.parse_lending_snapshot(
            &keys,
            &result,
            100,
            std::slice::from_ref(&self.plan),
            Some(r),
        )
    }
    fn valued(&self) -> Vec<SourceSnapshot> {
        let a = adapter();
        let mut sources = self.parse(&a, &registry(&[])).unwrap();
        for source in &mut sources {
            a.value_components(source, &prices(), 300);
        }
        sources
    }
    fn address(&self) -> String {
        self.plan.address().into()
    }
}

#[test]
fn juplend_earn_accrues_liquidity_interest_and_embedded_rewards_at_snapshot_time() {
    let fixture = Fixture::earn();
    let sources = fixture.valued();
    let position = &sources[0].positions[0];
    assert_eq!(
        position.components[0].amount,
        "11.946".parse::<Decimal>().unwrap()
    );
    assert_eq!(
        position.net_usd.unwrap(),
        "23.892".parse::<Decimal>().unwrap()
    );
    assert_eq!(position.debt_usd, Some(Decimal::ZERO));
    assert_eq!(sources[0].state_cursor, Some(300));
    assert!(sources[0].notices.is_empty());
}

#[test]
fn earn_details_preserve_receipt_identity_and_exact_shares_without_double_counting() {
    let fixture = Fixture::earn();
    let LendingPlan::JupEarn { receipt, .. } = &fixture.plan else {
        unreachable!()
    };
    let sources = fixture
        .parse(&adapter(), &registry(std::slice::from_ref(receipt)))
        .unwrap();
    let position = &sources[0].positions[0];
    assert_eq!(position.name, "Earn RECEIPT (A)");
    assert!(position.details.contains(receipt));
    assert!(position.details.contains("exact shares 10"));
    assert_eq!(position.components.len(), 1);
    assert_eq!(position.components[0].mint, key(1));
    assert!(position.mint.is_none());
}

#[test]
fn project0_nav_collateral_still_subtracts_debt_and_never_hides_a_missing_debt_price() {
    let a = adapter();
    let mut sources = Fixture::project0().parse(&a, &registry(&[])).unwrap();
    let mut quotes = prices();
    quotes.remove(&key(1));
    quotes.insert(
        crypto_portfolio_tui::chains::solana::SOL_MINT.into(),
        Price {
            usd: Decimal::from(100),
            block_id: 300,
            provenance: None,
        },
    );
    crypto_portfolio_tui::chains::solana::nav::apply(
        &[crypto_portfolio_tui::chains::solana::nav::NavRate {
            mint: key(1),
            ratio: Decimal::new(15, 1),
            slot: 300,
            description: "validated fixture NAV".into(),
        }],
        &mut quotes,
        300,
        20,
    );
    a.value_components(&mut sources[0], &quotes, 300);
    let position = &sources[0].positions[0];
    assert_eq!(
        position.net_usd,
        Some("15269.99985".parse::<Decimal>().unwrap())
    );
    assert!(
        position.components[0]
            .price_source
            .as_ref()
            .unwrap()
            .contains("NAV")
    );
    quotes.remove(&key(2));
    a.value_components(&mut sources[0], &quotes, 300);
    assert!(sources[0].positions[0].net_usd.is_none());
    assert!(sources[0].positions[0].debt_usd.is_none());
}

#[test]
fn borrow_receipt_metadata_checks_program_authority_mint_and_layout_before_probing() {
    let f = Fixture::borrow();
    let receipt = match &f.plan {
        LendingPlan::JupBorrow { receipt, .. } => receipt,
        _ => unreachable!(),
    };
    let metadata = f.accounts[&juplend::metadata_key(receipt).unwrap()].clone();
    assert!(juplend::borrow_metadata_hint(&metadata, receipt).unwrap());
    for case in 0..5 {
        let mut a = metadata.clone();
        match case {
            0 => a["owner"] = json!(TOKEN_PROGRAM),
            1 => edit(&mut a, |b| pk(b, 1, &key(99))),
            2 => edit(&mut a, |b| pk(b, 33, &key(99))),
            3 => edit(&mut a, |b| b[0] = 5),
            _ => a["data"][0] = json!(STANDARD.encode([4u8])),
        }
        assert!(
            !juplend::borrow_metadata_hint(&a, receipt).unwrap(),
            "case {case}"
        );
    }
}

#[test]
fn juplend_rewards_handle_future_ended_next_period_and_rate_cap() {
    for (case, expected) in [(0, "11.396"), (1, "11.396"), (2, "13.046"), (3, "14.146")] {
        let mut fixture = Fixture::earn();
        if case == 2 {
            let address = fixture.address();
            edit(fixture.accounts.get_mut(&address).unwrap(), |b| {
                u64_at(b, 123, NOW - YEAR)
            });
        }
        edit(
            fixture.accounts.get_mut(&key(90)).unwrap(),
            |b| match case {
                0 => u64_at(b, 56, NOW + YEAR),
                1 => {
                    u64_at(b, 56, NOW - YEAR);
                    u64_at(b, 48, YEAR / 2);
                }
                2 => {
                    u64_at(b, 56, NOW - YEAR);
                    u64_at(b, 48, YEAR / 2);
                    u64_at(b, 72, YEAR / 2);
                    u64_at(b, 80, 110_000_000);
                }
                _ => u64_at(b, 64, 11_000_000_000),
            },
        );
        let sources = fixture.valued();
        assert_eq!(
            sources[0].positions[0].components[0].amount,
            expected.parse::<Decimal>().unwrap(),
            "case {case}"
        );
    }
}

#[test]
fn juplend_borrow_values_collateral_minus_debt_and_allows_negative_equity() {
    let fixture = Fixture::borrow();
    let a = adapter();
    let mut sources = fixture.parse(&a, &registry(&[])).unwrap();
    a.value_components(&mut sources[0], &prices(), 300);
    let p = &sources[0].positions[0];
    assert_eq!(p.assets_usd, Some(Decimal::from(200)));
    assert_eq!(p.debt_usd, Some(Decimal::from(100)));
    assert_eq!(p.net_usd, Some(Decimal::from(100)));
    assert_eq!(p.ltv, Some(Decimal::new(5, 1)));
    assert_eq!(p.liquidation_ltv, Some(Decimal::new(9, 1)));
    let mut quotes = prices();
    quotes.get_mut(&key(2)).unwrap().usd = Decimal::from(3);
    let mut sources = fixture.parse(&a, &registry(&[])).unwrap();
    a.value_components(&mut sources[0], &quotes, 300);
    assert_eq!(sources[0].positions[0].net_usd, Some(Decimal::from(-100)));
}

#[test]
fn juplend_borrow_accrues_both_reserves_and_signed_vault_rate_magnifiers() {
    let mut fixture = Fixture::borrow();
    for mint in [key(1), key(2)] {
        fixture
            .accounts
            .insert(juplend::reserve_key(&mint).unwrap(), reserve(&mint, true));
    }
    let config = juplend::vault_key(b"vault_config", 7).unwrap();
    edit(fixture.accounts.get_mut(&config).unwrap(), |b| {
        u16_at(b, 10, 1000);
        u16_at(b, 12, 2000);
    });
    let sources = fixture.valued();
    let p = &sources[0].positions[0];
    assert_eq!(p.components[0].amount, "108.6".parse::<Decimal>().unwrap());
    assert_eq!(p.components[1].amount, Decimal::from(115));
    assert_eq!(p.net_usd.unwrap(), "102.2".parse::<Decimal>().unwrap());
}

#[test]
fn debt_is_priced_even_outside_the_registry_and_ignoring_a_receipt_cannot_hide_it() {
    let fixture = Fixture::borrow();
    let mut r = registry(&[]);
    r.tokens.remove(&key(2));
    let mut filter = TokenFilter::default();
    if let LendingPlan::JupBorrow { receipt, .. } = &fixture.plan {
        filter.ignore = vec![receipt.clone(), key(2)];
    }
    let a = Solana::new(config("https://example.com".into()), filter).unwrap();
    let mut sources = fixture.parse(&a, &r).unwrap();
    a.value_components(&mut sources[0], &prices(), 300);
    let p = &sources[0].positions[0];
    assert!(!p.ignored);
    assert_eq!(p.debt_usd, Some(Decimal::from(100)));
    assert_eq!(p.net_usd, Some(Decimal::from(100)));
    let mut quotes = prices();
    quotes.remove(&key(2));
    let mut sources = fixture.parse(&a, &r).unwrap();
    a.value_components(&mut sources[0], &quotes, 300);
    assert!(sources[0].positions[0].debt_usd.is_none());
    assert!(sources[0].positions[0].net_usd.is_none());
    assert!(!sources[0].notices.is_empty());
    let mut quotes = prices();
    quotes.remove(&key(1));
    let mut sources = fixture.parse(&a, &r).unwrap();
    a.value_components(&mut sources[0], &quotes, 300);
    assert_eq!(sources[0].positions[0].debt_usd, Some(Decimal::from(100)));
    assert!(sources[0].positions[0].assets_usd.is_none());
    assert!(sources[0].positions[0].net_usd.is_none());
}

#[test]
fn project0_empty_share_residue_does_not_create_a_phantom_liability() {
    let mut fixture = Fixture::project0();
    edit(fixture.accounts.get_mut(&key(46)).unwrap(), |b| {
        // Public BiCb account: sub-share USDC residue and one Q48 bit of BONK
        // liability. Both sides are empty under the program's share threshold.
        u128_at(b, 72 + 40, 101_770_571_588_616);
        u128_at(b, 176 + 56, 1);
    });
    let sources = fixture.valued();
    let position = &sources[0].positions[0];
    assert!(position.components.is_empty());
    assert_eq!(position.assets_usd, Some(Decimal::ZERO));
    assert_eq!(position.debt_usd, Some(Decimal::ZERO));
    assert_eq!(position.net_usd, Some(Decimal::ZERO));
}

#[test]
fn project0_empty_threshold_uses_shares_and_keeps_the_boundary_liability() {
    for shares in [Q - 1, Q, Q + 1] {
        let mut fixture = Fixture::project0();
        edit(fixture.accounts.get_mut(&key(46)).unwrap(), |b| {
            u128_at(b, 72 + 40, shares);
            u128_at(b, 176 + 56, shares);
        });
        for key in [key(47), key(48)] {
            edit(fixture.accounts.get_mut(&key).unwrap(), |b| {
                // A sub-share residue remains empty even when its indexed
                // quantity exceeds one native unit. No interest is pending.
                u128_at(b, 80, 2 * Q);
                u128_at(b, 96, 2 * Q);
                u64_at(b, 288, NOW);
            });
        }
        let sources = fixture.valued();
        let position = &sources[0].positions[0];
        if shares < Q {
            assert!(position.components.is_empty());
        } else {
            assert_eq!(position.components[0].amount, Decimal::new(2, 6));
            let debt = Decimal::new(if shares == Q { 2 } else { 3 }, 6);
            assert_eq!(position.components[1].amount, debt);
            assert!(position.debt_usd.unwrap() > Decimal::ZERO);
        }
    }
}

#[test]
fn project0_native_shares_accrue_to_snapshot_clock_with_conservative_rounding() {
    let sources = Fixture::project0().valued();
    let p = &sources[0].positions[0];
    assert_eq!(
        p.components[0].amount,
        "102.499999".parse::<Decimal>().unwrap()
    );
    assert_eq!(p.components[1].amount, Decimal::from(105));
    assert_eq!(p.net_usd.unwrap(), "99.999998".parse::<Decimal>().unwrap());
    assert_eq!(sources[0].source, "Project0");
    assert!(sources[0].notices.is_empty());
}

#[test]
fn project0_includes_group_insurance_and_bank_fees_and_excludes_halted_interest_time() {
    let mut fixture = Fixture::project0();
    edit(fixture.accounts.get_mut(&key(45)).unwrap(), |b| {
        u64_at(b, 40, 1);
        u128_at(b, 80, Q / 100);
        u128_at(b, 96, Q / 10);
    });
    edit(fixture.accounts.get_mut(&key(48)).unwrap(), |b| {
        u128_at(b, 416, Q / 100);
        u128_at(b, 432, Q / 5);
        u128_at(b, 448, Q * 2 / 100);
        u128_at(b, 464, Q * 3 / 10);
    });
    edit(fixture.accounts.get_mut(&key(47)).unwrap(), |b| {
        u64_at(b, 1760, NOW - YEAR / 4);
        u64_at(b, 1768, NOW - YEAR / 8);
        u64_at(b, 1840, YEAR / 8);
    });
    let sources = fixture.valued();
    let p = &sources[0].positions[0];
    assert_eq!(
        p.components[0].amount,
        "101.249999".parse::<Decimal>().unwrap()
    );
    assert_eq!(p.components[1].amount, Decimal::from(110));
}

#[test]
fn project0_adds_materialized_and_pending_borrow_premium_only_for_active_banks() {
    let mut fixture = Fixture::project0();
    edit(fixture.accounts.get_mut(&key(48)).unwrap(), |b| {
        u64_at(b, 840, 8192);
        u64_at(b, 1856, NOW - YEAR / 4);
    });
    edit(fixture.accounts.get_mut(&key(46)).unwrap(), |b| {
        u32_at(b, 176 + 36, u32::MAX / 100);
        u128_at(b, 176 + 72, 5_000_000 * Q);
    });
    let sources = fixture.valued();
    assert_eq!(
        sources[0].positions[0].components[1].amount,
        "112.625".parse::<Decimal>().unwrap()
    );
    edit(fixture.accounts.get_mut(&key(48)).unwrap(), |b| {
        u64_at(b, 840, 0)
    });
    let sources = fixture.valued();
    assert_eq!(
        sources[0].positions[0].components[1].amount,
        Decimal::from(105)
    );
}

#[test]
fn project0_juplend_bank_converts_ftoken_shares_once_with_the_same_snapshot() {
    let mut fixture = Fixture::project0();
    let earn = Fixture::earn();
    let market = earn.address();
    fixture.accounts.extend(
        earn.accounts
            .into_iter()
            .filter(|(key, _)| key != &crate::key(12)),
    );
    edit(fixture.accounts.get_mut(&key(47)).unwrap(), |b| {
        b[785] = 6;
        pk(b, 1560, &market);
    });
    let sources = fixture.valued();
    assert_eq!(sources.len(), 1);
    let p = &sources[0].positions[0];
    assert_eq!(p.components[0].amount, "119.46".parse::<Decimal>().unwrap());
    assert_eq!(p.net_usd.unwrap(), "133.92".parse::<Decimal>().unwrap());
}

#[test]
fn unsupported_venue_banks_and_smart_vaults_are_retained_as_unpriced_claims() {
    let mut p0 = Fixture::project0();
    edit(p0.accounts.get_mut(&key(47)).unwrap(), |b| b[785] = 255);
    let mut jup = Fixture::borrow();
    let cfg = juplend::vault_key(b"vault_config", 7).unwrap();
    edit(jup.accounts.get_mut(&cfg).unwrap(), |b| b[25] = 2);
    for fixture in [p0, jup] {
        let sources = fixture.valued();
        let p = &sources[0].positions[0];
        assert!(p.net_usd.is_none());
        assert!(p.valuation_error.is_some());
        assert!(!sources[0].notices.is_empty());
    }
}

#[test]
fn project0_unwraps_kamino_drift_and_solend_indices_in_underlying_units() {
    for tag in 3..=5 {
        let mut fixture = Fixture::project0();
        edit(fixture.accounts.get_mut(&key(47)).unwrap(), |b| {
            b[785] = tag;
            pk(b, 1560, &key(49));
        });
        let (program, b) = match tag {
            3 => {
                let mut b = bytes("Reserve", 8624);
                pk(&mut b, 128, &key(1));
                u64_at(&mut b, 272, 6);
                u64_at(&mut b, 224, 110_000_000);
                u128_at(&mut b, 232, 20_000_000u128 << 60);
                for (offset, fee) in [(344, 5_000_000u128), (360, 3_000_000), (376, 2_000_000)] {
                    u128_at(&mut b, offset, fee << 60);
                }
                u64_at(&mut b, 2592, 100_000_000);
                u64_at(&mut b, 16, 299);
                (project0::KAMINO, b)
            }
            4 => {
                // Drift shares use 1e9 precision even for a 6-decimal mint.
                edit(fixture.accounts.get_mut(&fixture.address()).unwrap(), |b| {
                    u128_at(b, 72 + 40, 100_000_000_000 * Q);
                });
                let mut b = bytes("SpotMarket", 776);
                pk(&mut b, 72, &key(1));
                u32_at(&mut b, 680, 6);
                u128_at(&mut b, 464, 12_000_000_000);
                u64_at(&mut b, 568, NOW - 1);
                (project0::DRIFT, b)
            }
            5 => {
                let mut b = vec![0; 619];
                b[0] = 1;
                pk(&mut b, 42, &key(1));
                b[74] = 6;
                u64_at(&mut b, 171, 110_000_000);
                u128_at(&mut b, 179, 20_000_000 * 1_000_000_000_000_000_000u128);
                u128_at(&mut b, 373, 10_000_000 * 1_000_000_000_000_000_000u128);
                u64_at(&mut b, 259, 100_000_000);
                u64_at(&mut b, 1, 299);
                (project0::SOLEND, b)
            }
            _ => unreachable!(),
        };
        fixture.accounts.insert(key(49), account(program, b));
        let sources = fixture.valued();
        assert_eq!(
            sources[0].positions[0].components[0].amount,
            Decimal::from(120),
            "tag {tag}"
        );
        assert!(
            sources[0]
                .notices
                .iter()
                .any(|n| n.contains("published conversion index"))
        );
        // A wrong venue mint must reject the refresh rather than value a different asset.
        edit(fixture.accounts.get_mut(&key(49)).unwrap(), |b| {
            pk(
                b,
                match tag {
                    3 => 128,
                    4 => 72,
                    _ => 42,
                },
                &key(2),
            );
        });
        assert!(fixture.parse(&adapter(), &registry(&[])).is_err());
    }
}

#[test]
fn juplend_borrow_follows_partial_full_historical_and_merged_liquidations() {
    let one_factor = (1u64 << 49) | 16350;
    let half_factor = one_factor - 1;
    for case in 0..5 {
        let mut fixture = Fixture::borrow();
        let tick = juplend::tick_key(7, 0).unwrap();
        edit(fixture.accounts.get_mut(&tick).unwrap(), |b| {
            b[14] = 1;
            u32_at(b, 28, 7);
            u64_at(b, 32, one_factor);
            if case == 1 {
                u32_at(b, 15, 2);
            }
            if case == 3 {
                b[27] = 1;
            }
        });
        if case == 1 {
            let mut history = bytes("TickIdLiquidation", 57);
            u16_at(&mut history, 8, 7);
            u32_at(&mut history, 14, 1);
            u32_at(&mut history, 19, 7);
            u64_at(&mut history, 23, one_factor);
            fixture.accounts.insert(
                juplend::history_key(7, 0, 1).unwrap(),
                account(BORROW, history),
            );
        }
        for id in if case == 2 { vec![7, 8] } else { vec![7] } {
            let mut branch = bytes("Branch", 47);
            u16_at(&mut branch, 8, 7);
            u32_at(&mut branch, 10, id);
            branch[14] = if case == 2 && id == 7 {
                2
            } else if case == 4 {
                3
            } else {
                1
            };
            i32_at(&mut branch, 15, 0);
            u32_at(&mut branch, 19, 0x3fffffff);
            u64_at(
                &mut branch,
                31,
                if case == 2 && id == 7 {
                    one_factor
                } else {
                    half_factor
                },
            );
            u32_at(&mut branch, 39, 8);
            fixture
                .accounts
                .insert(juplend::branch_key(7, id).unwrap(), account(BORROW, branch));
        }
        let sources = fixture.valued();
        let p = &sources[0].positions[0];
        if case >= 3 {
            assert_eq!(p.net_usd, Some(Decimal::ZERO));
        } else {
            assert_eq!(
                p.components[0].amount,
                "49.995".parse::<Decimal>().unwrap(),
                "case {case}"
            );
            // The two-unit dust deduction is 2e-9 tokens, not 2e-6.
            assert_eq!(
                p.components[1].amount,
                "49.994999998".parse::<Decimal>().unwrap(),
                "case {case}"
            );
            assert_eq!(
                p.net_usd.unwrap(),
                "49.995000002".parse::<Decimal>().unwrap()
            );
        }
    }
}

#[test]
fn supply_only_and_closed_borrow_positions_do_not_retain_a_fictitious_liability() {
    let mut fixture = Fixture::borrow();
    let address = fixture.address();
    edit(fixture.accounts.get_mut(&address).unwrap(), |b| {
        b[46] = 1;
        i32_at(b, 47, i32::MIN);
        u64_at(b, 63, u64::MAX);
    });
    fixture.accounts.remove(&juplend::tick_key(7, 0).unwrap());
    let sources = fixture.valued();
    assert_eq!(sources[0].positions[0].assets_usd, Some(Decimal::from(200)));
    assert_eq!(sources[0].positions[0].debt_usd, Some(Decimal::ZERO));
    fixture.accounts.insert(address, Value::Null);
    assert!(fixture.valued().is_empty());
}

#[tokio::test]
async fn lending_discovery_valuation_and_receipts_use_one_final_bank_and_shared_price_batch() {
    for case in 0..3 {
        let server = MockServer::start().await;
        let fixture = match case {
            0 => Fixture::earn(),
            1 => Fixture::borrow(),
            _ => Fixture::project0(),
        };
        let plan = fixture.plan.clone();
        let mut discovery = fixture.accounts.clone();
        if case == 1 {
            for n in 100..130u8 {
                discovery.insert(key(n), mint(0, 1, None));
                discovery.insert(key(n + 100), token(&key(n), &key(42), 1, 0));
            }
        }
        let owned_tokens = discovery
            .iter()
            .filter(|(_, a)| {
                a["data"]["parsed"]["type"] == "account"
                    && a["data"]["parsed"]["info"]["owner"] == key(42)
            })
            .map(|(key, _)| json!({"pubkey":key}))
            .collect::<Vec<_>>();
        let mut final_accounts = discovery.clone();
        if case == 0 {
            final_accounts.get_mut(&key(12)).unwrap()["data"]["parsed"]["info"]["tokenAmount"]["amount"] =
                json!("20000000");
        }
        if case == 2 {
            edit(final_accounts.get_mut(&key(46)).unwrap(), |b| {
                u128_at(b, 176 + 56, 120_000_000 * Q)
            });
        }
        let count = Arc::new(AtomicUsize::new(0));
        let counter = count.clone();
        let receipt = match &plan {
            LendingPlan::JupEarn { receipt, .. } | LendingPlan::JupBorrow { receipt, .. } => {
                Some(receipt.clone())
            }
            _ => None,
        };
        let mut reg = vec![json!({"id":key(1),"symbol":"A","isVerified":true})];
        if let Some(mint) = &receipt {
            reg.push(json!({"id":mint,"symbol":"RECEIPT","isVerified":true}));
        }
        Mock::given(method("GET"))
            .and(path("/tokens/v2/tag"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(reg)))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/price/v3")).respond_with(move|request:&Request| {
            let ids=request.url.query_pairs().find(|(name,_)|name=="ids").unwrap().1;
            let requested=ids.split(',').map(str::to_owned).collect::<BTreeSet<_>>();
            assert_eq!(requested,if case==0 {BTreeSet::from([key(1)])}else{BTreeSet::from([key(1),key(2)])});
            ResponseTemplate::new(200).set_body_json(json!({key(1):{"usdPrice":2,"blockId":300},key(2):{"usdPrice":1,"blockId":300}}))
        }).expect(1).mount(&server).await;
        Mock::given(method("POST")).respond_with(move|request:&Request| {
            let body:Value=request.body_json().unwrap();let params=&body["params"];
            let response=match body["method"].as_str().unwrap() {
                "getTokenAccountsByOwner"=>json!({"context":{"slot":101},"value":if params[1]["programId"]==TOKEN_PROGRAM {owned_tokens.clone()}else{vec![]}}),
                "getSlot"=>json!(300),
                "getProgramAccounts"=>{
                    if params[0]==BORROW {assert_eq!(params[1]["filters"][1]["memcmp"]["bytes"],juplend::BorrowState::read(&discovery,plan.address()).unwrap().receipt);}
                    let program=match case {0=>EARN,1=>BORROW,_=>project0::PROGRAM};
                    let values=if params[0]==program {vec![{
                        let mut account=discovery[plan.address()].clone();
                        if params[1]["dataSlice"].is_object() {
                            let data=STANDARD.decode(account["data"][0].as_str().unwrap()).unwrap();
                            let offset=params[1]["dataSlice"]["offset"].as_u64().unwrap() as usize;
                            account["data"]=json!([STANDARD.encode(&data[offset..offset+32]),"base64"]);
                        }
                        json!({"pubkey":plan.address(),"account":account})
                    }]}else{vec![]};
                    json!({"context":{"slot":params[1]["minContextSlot"].as_u64().unwrap()+1},"value":values})
                }
                "getMultipleAccounts"=>{
                    let keys=params[0].as_array().unwrap();let final_read=keys.iter().any(|k|k==CLOCK) && keys.iter().any(|k|k==&key(42));
                    let source=if final_read {counter.fetch_add(1,Ordering::SeqCst);assert!(keys.len()<=100);&final_accounts}else{&discovery};
                    json!({"context":{"slot":if final_read {300}else{params[1]["minContextSlot"].as_u64().unwrap()+1}},"value":keys.iter().map(|k|source.get(k.as_str().unwrap()).cloned().unwrap_or(Value::Null)).collect::<Vec<_>>()})
                }
                other=>panic!("Unexpected RPC {other}"),
            };
            ResponseTemplate::new(200).set_body_json(json!({"result":response}))
        }).mount(&server).await;
        let mut filter = TokenFilter::default();
        if case > 0 {
            filter.ignore.push(key(2));
        }
        let mut a = Solana::new(config(server.uri()), filter).unwrap();
        a.jupiter.api_url = server.uri();
        let results = a.read_sources(100).await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let mut portfolio = Portfolio::default();
        assert!(
            portfolio.apply_batch("solana", results),
            "case {case}: {:?}",
            portfolio.errors
        );
        assert_eq!(portfolio.chains["solana"].snapshot_cursor, Some(300));
        assert!(
            portfolio
                .sources
                .values()
                .all(|s| s.state_cursor == Some(300))
        );
        assert_eq!(
            portfolio
                .sources
                .values()
                .find(|s| s.source == "Wallet")
                .unwrap()
                .positions
                .len(),
            if case == 1 { 30 } else { 0 }
        );
        assert_eq!(
            portfolio.total(),
            match case {
                0 => "47.784",
                1 => "100",
                _ => "78.999998",
            }
            .parse::<Decimal>()
            .unwrap()
        );
        assert!(!portfolio.incomplete());
        portfolio.sample();
        assert_eq!(portfolio.history.len(), 1);
    }
}

#[test]
fn ownership_transfers_and_invalid_clock_or_dependencies_never_reuse_discovery_values() {
    let a = adapter();
    let mut p0 = Fixture::project0();
    edit(p0.accounts.get_mut(&key(46)).unwrap(), |b| {
        pk(b, 40, &key(43))
    });
    assert!(p0.parse(&a, &registry(&[])).unwrap().is_empty());
    let mut jup = Fixture::borrow();
    jup.accounts.get_mut(&key(12)).unwrap()["data"]["parsed"]["info"]["owner"] = json!(key(43));
    assert!(jup.parse(&a, &registry(&[])).unwrap().is_empty());
    let mut earn = Fixture::earn();
    edit(earn.accounts.get_mut(CLOCK).unwrap(), |b| u64_at(b, 0, 299));
    assert!(earn.parse(&a, &registry(&[])).is_err());
    let mut earn = Fixture::earn();
    earn.accounts
        .remove(&juplend::reserve_key(&key(1)).unwrap());
    assert!(earn.parse(&a, &registry(&[])).is_err());
}

#[test]
fn juplend_borrow_uses_nine_decimal_protocol_units_for_each_underlying_mint() {
    for (collateral_decimals, debt_decimals) in [(9, 6), (6, 9), (8, 6), (6, 6), (0, 9)] {
        let mut fixture = Fixture::borrow();
        let address = fixture.address();
        edit(fixture.accounts.get_mut(&address).unwrap(), |bytes| {
            // Vault balances use 1e9 units, independently of mint precision.
            u64_at(bytes, 55, 100_000_000_000);
        });
        fixture
            .accounts
            .insert(key(1), mint(collateral_decimals, 1_000_000_000_000, None));
        fixture
            .accounts
            .insert(key(2), mint(debt_decimals, 1_000_000_000_000, None));
        let reader = adapter();
        let mut sources = fixture.parse(&reader, &registry(&[])).unwrap();
        let mut quotes = prices();
        quotes.get_mut(&key(1)).unwrap().usd = Decimal::from(100);
        reader.value_components(&mut sources[0], &quotes, 300);
        let position = &sources[0].positions[0];
        assert_eq!(
            position.components[0].amount,
            Decimal::from(100),
            "collateral decimals {collateral_decimals}"
        );
        assert_eq!(
            position.components[1].amount,
            Decimal::from(100),
            "debt decimals {debt_decimals}"
        );
        assert_eq!(position.assets_usd, Some(Decimal::from(10_000)));
        assert_eq!(position.debt_usd, Some(Decimal::from(100)));
        assert_eq!(position.net_usd, Some(Decimal::from(9900)));
    }
}
