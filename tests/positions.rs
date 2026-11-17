use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_portfolio_tui::{
    chains::solana::{
        SOL_MINT, Solana, TOKEN_PROGRAM,
        jupiter::{Price, Prices, Registry},
        protocols::{
            lending::CLOCK,
            lp::accounts::*,
            positions::{Plan, kamino_liquidity as kliq, save, stake},
        },
    },
    config::{Config, TokenFilter},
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
type Accounts = BTreeMap<String, Value>;
const W: u128 = 1_000_000_000_000_000_000;
const Q: u128 = 1 << 64;
const NOW: u64 = 1_800_000_000;
fn key(n: u8) -> String {
    bs58::encode([n; 32]).into_string()
}
fn u64at(b: &mut [u8], at: usize, n: u64) {
    b[at..at + 8].copy_from_slice(&n.to_le_bytes())
}
fn u128at(b: &mut [u8], at: usize, n: u128) {
    b[at..at + 16].copy_from_slice(&n.to_le_bytes())
}
fn i32at(b: &mut [u8], at: usize, n: i32) {
    b[at..at + 4].copy_from_slice(&n.to_le_bytes())
}
fn pk(b: &mut [u8], at: usize, n: u8) {
    b[at..at + 32].fill(n)
}
fn bytes(name: &str, len: usize) -> Vec<u8> {
    let mut b = vec![0; len];
    if !name.is_empty() {
        b[..8].copy_from_slice(&discriminator(name))
    }
    b
}
fn account(program: &str, b: Vec<u8>) -> Value {
    json!({"owner":program,"lamports":1,"data":[STANDARD.encode(b),"base64"]})
}
fn edit(a: &mut Value, f: impl FnOnce(&mut [u8])) {
    let mut b = STANDARD.decode(a["data"][0].as_str().unwrap()).unwrap();
    f(&mut b);
    a["data"][0] = json!(STANDARD.encode(b));
}
fn mint(dec: u8, authority: Option<String>) -> Value {
    json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"mint","info":{"decimals":dec,"supply":"999999999999","mintAuthority":authority}}}})
}
fn token(mint: &str, owner: &str, amount: u64, dec: u8) -> Value {
    json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"account","info":{"mint":mint,"owner":owner,"tokenAmount":{"amount":amount.to_string(),"decimals":dec}}}}})
}
fn config(url: &str) -> crypto_portfolio_tui::config::ChainConfig {
    let cfg:Config=toml::from_str(&format!("[[wallets]]\nlabel = 'Test'\naddress = '{0}'\nchains = [\"solana\"]\n\n[chains.solana]\nrpc_url = {url:?}\nrefresh_every_slots = 20\nkamino = false\njup_staking = false\n[chains.solana.lending]\njuplend = false\nproject0 = false\nsave = true\n[chains.solana.liquidity]\nenabled = false\n",key(42))).unwrap();
    cfg.chains["solana"].as_solana().unwrap().clone()
}
fn adapter() -> Solana {
    Solana::new(config("http://example.com"), TokenFilter::default()).unwrap()
}
fn base() -> Accounts {
    let mut clock = vec![0; 40];
    u64at(&mut clock, 0, 300);
    u64at(&mut clock, 16, 10);
    u64at(&mut clock, 32, NOW);
    BTreeMap::from([
        (
            key(42),
            json!({"owner":"11111111111111111111111111111111","lamports":0}),
        ),
        (key(1), mint(6, None)),
        (key(2), mint(6, None)),
        (
            CLOCK.into(),
            account("Sysvar1111111111111111111111111111111111111", clock),
        ),
    ])
}
fn parse(a: &Solana, accounts: &Accounts, plans: &[Plan]) -> anyhow::Result<Vec<SourceSnapshot>> {
    let reg = Registry::parse(&json!([{"id":key(1),"symbol":"A","isVerified":true}])).unwrap();
    a.parse_positions_snapshot(
        &accounts.keys().cloned().collect::<Vec<_>>(),
        &json!({"context":{"slot":300},"value":accounts.values().collect::<Vec<_>>()}),
        100,
        plans,
        Some(&reg),
    )
}
fn valued(accounts: &Accounts, plans: &[Plan]) -> Vec<SourceSnapshot> {
    let a = adapter();
    let mut s = parse(&a, accounts, plans).unwrap();
    let prices = Prices::from([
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
        (
            SOL_MINT.into(),
            Price {
                provenance: None,
                usd: Decimal::from(100),
                block_id: 300,
            },
        ),
    ]);
    for source in &mut s {
        a.value_components(source, &prices, 300)
    }
    s
}
fn reserve(mint_n: u8, receipt: u8) -> Value {
    let mut b = vec![0; 619];
    b[0] = 1;
    u64at(&mut b, 1, 300);
    pk(&mut b, 10, 40);
    pk(&mut b, 42, mint_n);
    b[74] = 6;
    u64at(&mut b, 171, 500_000_000);
    u128at(&mut b, 179, 500_000_000 * W);
    u128at(&mut b, 195, W);
    pk(&mut b, 227, receipt);
    u64at(&mut b, 259, 1_000_000_000);
    b[299] = 80;
    b[470] = 90;
    account(save::PROGRAM, b)
}
fn save_fixture() -> (Accounts, Vec<Plan>) {
    let mut a = base();
    a.insert(key(20), reserve(1, 8));
    a.insert(key(21), reserve(2, 9));
    a.insert(key(8), mint(6, None));
    a.insert(key(12), token(&key(8), &key(42), 10_000_000, 6));
    let mut o = vec![0; 1300];
    o[0] = 1;
    u64at(&mut o, 1, 300);
    pk(&mut o, 10, 40);
    pk(&mut o, 42, 42);
    o[202] = 1;
    o[203] = 1;
    pk(&mut o, 204, 20);
    u64at(&mut o, 236, 100_000_000);
    pk(&mut o, 292, 21);
    u128at(&mut o, 324, W);
    u128at(&mut o, 340, 20_000_000 * W);
    a.insert(key(22), account(save::PROGRAM, o));
    (
        a,
        vec![
            Plan::SaveObligation { address: key(22) },
            Plan::SaveReceipt {
                address: key(20),
                receipt: key(8),
            },
        ],
    )
}

#[test]
fn native_stake_counts_full_lamports_by_withdrawal_authority_and_keeps_lockup_visible() {
    let mut a = base();
    let mut b = vec![0; 200];
    b[..4].copy_from_slice(&2u32.to_le_bytes());
    u64at(&mut b, 4, 2_282_880);
    pk(&mut b, 12, 99);
    pk(&mut b, 44, 42);
    u64at(&mut b, 76, NOW + 100);
    u64at(&mut b, 84, 11);
    pk(&mut b, 92, 77);
    pk(&mut b, 124, 98);
    u64at(&mut b, 156, 9_000_000_000);
    u64at(&mut b, 164, 9);
    u64at(&mut b, 172, 10);
    let mut stake_account = account(stake::PROGRAM, b);
    stake_account["lamports"] = json!(10_002_282_880u64);
    a.insert(key(23), stake_account);
    let p = vec![Plan::Stake { address: key(23) }];
    let s = valued(&a, &p);
    assert_eq!(
        s[0].positions[0].net_usd,
        Some("1000.228288".parse().unwrap())
    );
    assert!(s[0].positions[0].details.contains("Lockup in force"));
    edit(a.get_mut(&key(23)).unwrap(), |b| pk(b, 44, 43));
    assert!(parse(&adapter(), &a, &p).unwrap().is_empty());
    a.insert(key(23), Value::Null);
    assert!(parse(&adapter(), &a, &p).unwrap().is_empty());
}
#[test]
fn native_stake_accepts_rpc_parsed_initialized_and_delegated_states() {
    for (kind, rent) in [
        ("initialized", json!(2282880)),
        ("delegated", json!("2282880")),
    ] {
        let mut a = base();
        a.insert(key(23),json!({"owner":stake::PROGRAM,"lamports":2_000_000_000,"data":{"parsed":{"type":kind,"info":{"meta":{"authorized":{"withdrawer":key(42),"staker":key(99)},"rentExemptReserve":rent,"lockup":{"unixTimestamp":0,"epoch":0,"custodian":key(0)}}}}}}));
        assert_eq!(
            valued(&a, &[Plan::Stake { address: key(23) }])[0].positions[0].net_usd,
            Some(Decimal::from(200))
        );
    }
}
#[test]
fn save_pledged_and_unpledged_collateral_are_distinct_and_debt_cannot_be_filtered() {
    let (a, p) = save_fixture();
    let mut ad = adapter();
    ad.filter.ignore = vec![key(2)];
    let mut s = parse(&ad, &a, &p).unwrap();
    let prices = Prices::from([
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
    ]);
    for src in &mut s {
        ad.value_components(src, &prices, 300)
    }
    assert_eq!(s.len(), 1);
    assert_eq!(
        s[0].positions
            .iter()
            .filter_map(|p| p.net_usd)
            .sum::<Decimal>(),
        Decimal::from(200)
    );
    let obligation = s[0]
        .positions
        .iter()
        .find(|p| p.name == "Lending / borrowing")
        .unwrap();
    assert_eq!(obligation.net_usd, Some(Decimal::from(180)));
    assert_eq!(obligation.ltv, Some(Decimal::new(1, 1)));
    let mut missing = prices;
    missing.remove(&key(2));
    let mut s = parse(&ad, &a, &p).unwrap();
    ad.value_components(&mut s[0], &missing, 300);
    assert!(
        s[0].positions
            .iter()
            .find(|p| p.name == "Lending / borrowing")
            .unwrap()
            .net_usd
            .is_none()
    );
}
#[test]
fn save_interest_uses_slot_compounding_protocol_fees_and_conservative_debt_rounding() {
    let mut a = base();
    a.insert(key(20), reserve(1, 8));
    edit(a.get_mut(&key(20)).unwrap(), |b| {
        u64at(b, 1, 297);
        for at in [303, 304, 305] {
            b[at] = 100
        }
        b[372] = 10;
        u64at(b, 471, 100);
    });
    let r = save::Reserve::read(&a, &key(20), 300).unwrap();
    let step = W / 63_072_000;
    let v = W + step;
    let square = v * v / W;
    let growth = v * square / W;
    assert_eq!(r.borrow_index, num_bigint::BigUint::from(growth));
    assert!(r.collateral(100_000_000).unwrap() >= 100_000_002);
    assert_eq!(r.debt(W, 20_000_000 * W).unwrap(), 20_000_001);
    assert!(save::Reserve::read(&a, &key(20), 296).is_err());
    assert!(r.debt(0, 1).is_err());
}
#[test]
fn save_rejects_bad_counts_wrong_market_missing_reserves_and_transferred_obligations() {
    let (a, p) = save_fixture();
    for case in 0..4 {
        let mut a = a.clone();
        match case {
            0 => edit(a.get_mut(&key(22)).unwrap(), |b| b[202] = 11),
            1 => edit(a.get_mut(&key(21)).unwrap(), |b| pk(b, 10, 41)),
            2 => {
                a.remove(&key(21));
            }
            _ => edit(a.get_mut(&key(22)).unwrap(), |b| pk(b, 42, 43)),
        };
        let result = parse(&adapter(), &a, &p);
        if case == 3 {
            assert_eq!(result.unwrap()[0].positions.len(), 1)
        } else {
            assert!(result.is_err(), "case {case}")
        }
    }
}

#[test]
fn save_interest_interpolates_all_three_rate_curve_segments() {
    for (utilization, apr) in [(40u64, 6u64), (85, 20), (95, 80)] {
        let mut a = base();
        a.insert(key(20), reserve(1, 8));
        edit(a.get_mut(&key(20)).unwrap(), |b| {
            u64at(b, 1, 299);
            u64at(b, 171, (100 - utilization) * 10_000_000);
            u128at(b, 179, utilization as u128 * 10_000_000 * W);
            b[303] = 2;
            b[304] = 10;
            b[305] = 30;
            u64at(b, 471, 130);
        });
        let r = save::Reserve::read(&a, &key(20), 300).unwrap();
        assert_eq!(
            r.borrow_index,
            num_bigint::BigUint::from(W + (W * apr as u128 / 100) / 63_072_000),
            "utilization {utilization}%"
        );
    }
}

fn kliq_fixture(dex: u64) -> (Accounts, Vec<Plan>) {
    let mut a = base();
    a.insert(key(1), mint(2, None));
    a.insert(key(2), mint(3, None));
    let mut b = bytes("WhirlpoolStrategy", 4064);
    pk(&mut b, 40, 30);
    pk(&mut b, 72, 31);
    pk(&mut b, 112, 11);
    pk(&mut b, 272, 13);
    pk(&mut b, 304, 7);
    pk(&mut b, 368, 14);
    pk(&mut b, 400, 15);
    pk(&mut b, 432, 16);
    pk(&mut b, 544, 1);
    pk(&mut b, 576, 2);
    u64at(&mut b, 608, 2);
    u64at(&mut b, 616, 3);
    u64at(&mut b, 624, 1000);
    u64at(&mut b, 632, 2000);
    pk(&mut b, 720, 8);
    u64at(&mut b, 752, 6);
    u64at(&mut b, 800, 1000);
    u64at(&mut b, 1144, 1000);
    u64at(&mut b, 1544, dex);
    let authority = pda(kliq::PROGRAM, &[b"authority", &key_bytes(&key(8)).unwrap()]).unwrap();
    b[760..792].copy_from_slice(&key_bytes(&authority).unwrap());
    let mut global = bytes("GlobalConfig", 26832);
    u64at(&mut global, 10488, 2000);
    a.extend([
        (key(24), account(kliq::PROGRAM, b)),
        (key(30), account(kliq::PROGRAM, global)),
        (key(8), mint(6, Some(authority))),
        (key(12), token(&key(8), &key(42), 100, 6)),
        (key(14), token(&key(7), &key(31), 1, 0)),
        (key(7), mint(0, None)),
        (key(15), token(&key(1), &key(31), 1000, 2)),
        (key(16), token(&key(2), &key(31), 2000, 3)),
    ]);
    let protocol = match dex {
        0 => Protocol::Orca,
        1 => Protocol::RayClmm,
        _ => Protocol::Dlmm,
    };
    if dex < 2 {
        let mut pool = bytes(
            if dex == 0 { "Whirlpool" } else { "PoolState" },
            if dex == 0 { 653 } else { 1544 },
        );
        let mut pos = bytes(
            if dex == 0 {
                "Position"
            } else {
                "PersonalPositionState"
            },
            if dex == 0 { 216 } else { 281 },
        );
        if dex == 0 {
            pool[41] = 1;
            u128at(&mut pool, 65, Q);
            pk(&mut pool, 101, 1);
            pk(&mut pool, 181, 2);
            u128at(&mut pool, 165, 3 * Q);
            u128at(&mut pool, 245, 5 * Q);
            pk(&mut pos, 8, 11);
            pk(&mut pos, 40, 7);
            u128at(&mut pos, 72, 1000);
            i32at(&mut pos, 88, -100);
            i32at(&mut pos, 92, 100);
            u64at(&mut pos, 112, 7);
            u64at(&mut pos, 136, 11);
        } else {
            pk(&mut pool, 73, 1);
            pk(&mut pool, 105, 2);
            pool[235] = 1;
            u128at(&mut pool, 253, Q);
            u128at(&mut pool, 277, 3 * Q);
            u128at(&mut pool, 293, 5 * Q);
            pk(&mut pos, 9, 7);
            pk(&mut pos, 41, 11);
            i32at(&mut pos, 73, -100);
            i32at(&mut pos, 77, 100);
            u128at(&mut pos, 81, 1000);
            u64at(&mut pos, 129, 7);
            u64at(&mut pos, 137, 11);
        }
        for tick in [-100i32, 100] {
            let start = if dex == 0 {
                tick.div_euclid(88) * 88
            } else {
                tick.div_euclid(60) * 60
            };
            let mut arr = bytes(
                if dex == 0 {
                    "TickArray"
                } else {
                    "TickArrayState"
                },
                if dex == 0 { 9988 } else { 10240 },
            );
            let at = if dex == 0 {
                i32at(&mut arr, 8, start);
                pk(&mut arr, 9956, 11);
                let at = 12 + (tick - start) as usize * 113;
                arr[at] = 1;
                at + 33
            } else {
                pk(&mut arr, 8, 11);
                i32at(&mut arr, 40, start);
                let at = 44 + (tick - start) as usize * 168;
                i32at(&mut arr, at, tick);
                at + 36
            };
            u128at(&mut arr, at, Q);
            u128at(&mut arr, at + 16, if tick < 0 { Q } else { 2 * Q });
            a.insert(
                tick_address(protocol, protocol.program(), &key(11), tick, 1).unwrap(),
                account(protocol.program(), arr),
            );
        }
        a.insert(key(11), account(protocol.program(), pool));
        a.insert(key(13), account(protocol.program(), pos));
    } else {
        let mut pool = bytes("LbPair", 904);
        pk(&mut pool, 88, 1);
        pk(&mut pool, 120, 2);
        let mut pos = bytes("PositionV2", 8120);
        pk(&mut pos, 8, 11);
        pk(&mut pos, 40, 31);
        i32at(&mut pos, 7912, 0);
        i32at(&mut pos, 7916, 0);
        u128at(&mut pos, 72, 2 * Q);
        u128at(&mut pos, 4552, Q);
        u128at(&mut pos, 4568, 2 * Q);
        u64at(&mut pos, 4584, 1001);
        u64at(&mut pos, 4592, 2002);
        let mut arr = bytes("BinArray", 10136);
        pk(&mut arr, 24, 11);
        u64at(&mut arr, 56, 1000);
        u64at(&mut arr, 64, 2000);
        u128at(&mut arr, 88, 10 * Q);
        u128at(&mut arr, 136, 4 * Q);
        u128at(&mut arr, 152, 6 * Q);
        a.insert(key(11), account(DLMM, pool));
        a.insert(key(13), account(DLMM, pos));
        a.insert(
            pda(
                DLMM,
                &[
                    b"bin_array",
                    &key_bytes(&key(11)).unwrap(),
                    &0i64.to_le_bytes(),
                ],
            )
            .unwrap(),
            account(DLMM, arr),
        );
    }
    (
        a,
        vec![Plan::KaminoLiquidity {
            address: key(24),
            receipt: key(8),
            users: vec![],
        }],
    )
}
#[test]
fn kamino_liquidity_values_idle_inventory_live_principal_and_fees_net_of_global_minimum() {
    for dex in 0..3 {
        let (a, p) = kliq_fixture(dex);
        let s = valued(&a, &p);
        let pos = &s[0].positions[0];
        let find = |kind: &str, mint: &str| {
            pos.components
                .iter()
                .find(|c| c.kind == kind && c.mint == mint)
                .map(|c| c.amount)
                .unwrap_or(Decimal::ZERO)
        };
        assert_eq!(
            find("principal", &key(1)),
            if dex < 2 { "1" } else { "1.2" }
                .parse::<Decimal>()
                .unwrap()
        );
        assert_eq!(find("fees", &key(1)), "0.8".parse::<Decimal>().unwrap());
        assert_eq!(find("fees", &key(2)), "0.16".parse::<Decimal>().unwrap());
        assert_eq!(pos.accounts[0], key(24));
        assert_eq!(s[0].state_cursor, Some(300));
    }
}
#[test]
fn kamino_farm_includes_active_pending_deposit_and_pending_withdrawal_once() {
    let (mut a, mut p) = kliq_fixture(0);
    edit(a.get_mut(&key(24)).unwrap(), |b| pk(b, 2120, 50));
    let mut farm = bytes("FarmState", 8336);
    pk(&mut farm, 72, 8);
    u64at(&mut farm, 7248, 200);
    u128at(&mut farm, 7408, 200 * W);
    u64at(&mut farm, 7440, 50);
    u128at(&mut farm, 7424, 50 * W);
    let mut user = bytes("UserState", 920);
    pk(&mut user, 16, 50);
    pk(&mut user, 48, 42);
    u128at(&mut user, 408, 100 * W);
    u128at(&mut user, 424, 20 * W);
    u128at(&mut user, 448, 30 * W);
    a.insert(key(50), account(kliq::FARMS, farm));
    a.insert(key(51), account(kliq::FARMS, user));
    if let Plan::KaminoLiquidity { users, .. } = &mut p[0] {
        users.push(key(51));
    }
    let s = valued(&a, &p);
    assert!(s[0].positions[0].details.contains("owned raw shares 250"));
    assert!(
        s[0].notices
            .iter()
            .any(|n| n.contains("separate farm rewards"))
    );
    if let Plan::KaminoLiquidity { users, .. } = &mut p[0] {
        users.push(key(51));
    }
    assert!(parse(&adapter(), &a, &p).is_err());
    if let Plan::KaminoLiquidity { users, .. } = &mut p[0] {
        users.pop();
    }
    edit(a.get_mut(&key(51)).unwrap(), |b| pk(b, 48, 43));
    assert!(
        valued(&a, &p)[0].positions[0]
            .details
            .contains("owned raw shares 100")
    );
    edit(a.get_mut(&key(50)).unwrap(), |b| u64at(b, 7248, 199));
    edit(a.get_mut(&key(51)).unwrap(), |b| pk(b, 48, 42));
    let unknown = valued(&a, &p);
    assert!(
        unknown[0].positions[0]
            .valuation_error
            .as_ref()
            .unwrap()
            .contains("unsupported share conversion")
    );
    assert_eq!(unknown[0].positions[0].net_usd, None);
}
#[test]
fn kamino_rejects_transferred_position_nfts_missing_arrays_and_receipt_supply_changes() {
    for case in 0..4 {
        let (mut a, p) = kliq_fixture(0);
        match case {
            0 => {
                a.get_mut(&key(14)).unwrap()["data"]["parsed"]["info"]["owner"] = json!(key(99));
            }
            1 => {
                a.remove(&tick_address(Protocol::Orca, ORCA, &key(11), 100, 1).unwrap());
            }
            2 => edit(a.get_mut(&key(24)).unwrap(), |b| u64at(b, 800, 1)),
            _ => {
                a.get_mut(&key(15)).unwrap()["data"]["parsed"]["info"]["tokenAmount"]["amount"] =
                    json!("1");
            }
        }
        assert!(parse(&adapter(), &a, &p).is_err(), "case {case}");
    }
}

#[test]
fn exited_farm_users_do_not_block_wallet_shares_and_live_unsupported_claims_remain_unknown() {
    for delegated in [false, true] {
        let (mut accounts, mut plans) = kliq_fixture(0);
        edit(accounts.get_mut(&key(24)).unwrap(), |b| pk(b, 2120, 50));
        let mut farm = bytes("FarmState", 8336);
        pk(&mut farm, 72, 8);
        u64at(&mut farm, 7248, 200);
        u128at(&mut farm, 7408, 199 * W);
        farm[7362] = u8::from(delegated);
        let mut user = bytes("UserState", 920);
        pk(&mut user, 16, 50);
        pk(&mut user, 48, 42);
        user[80] = u8::from(delegated);
        accounts.insert(key(50), account(kliq::FARMS, farm));
        accounts.insert(key(51), account(kliq::FARMS, user));
        if let Plan::KaminoLiquidity { users, .. } = &mut plans[0] {
            users.push(key(51));
        }
        assert!(
            valued(&accounts, &plans)[0].positions[0]
                .details
                .contains("owned raw shares 100")
        );
        // Current principal keeps the original conversion guard: no zero or
        // invented unit conversion is published even with all prices supplied.
        for offset in [408, 424, 448] {
            edit(accounts.get_mut(&key(51)).unwrap(), |b| {
                u128at(b, offset, W)
            });
            let result = valued(&accounts, &plans);
            let position = &result[0].positions[0];
            assert!(position.valuation_error.is_some());
            assert!(position.components.is_empty());
            assert_eq!(position.amount, None);
            assert_eq!(position.assets_usd, None);
            assert_eq!(position.debt_usd, None);
            assert_eq!(position.net_usd, None);
            let mut portfolio = Portfolio::default();
            assert!(portfolio.apply_batch(
                "solana",
                vec![(
                    format!("solana/{}/Kamino Liquidity", key(42)),
                    Ok(result[0].clone())
                )]
            ));
            assert_eq!(portfolio.unpriced(), 1);
            assert!(portfolio.output().partial);
            edit(accounts.get_mut(&key(51)).unwrap(), |b| {
                u128at(b, offset, 0)
            });
        }
        // An unsupported first claim must not mask a bad relationship in a
        // later farm user or skip validation of the underlying DEX custody.
        edit(accounts.get_mut(&key(51)).unwrap(), |b| u128at(b, 408, W));
        let mut invalid_user = accounts[&key(51)].clone();
        edit(&mut invalid_user, |b| pk(b, 16, 53));
        accounts.insert(key(52), invalid_user);
        accounts.insert(key(53), accounts[&key(50)].clone());
        if let Plan::KaminoLiquidity { users, .. } = &mut plans[0] {
            users.push(key(52));
        }
        assert!(parse(&adapter(), &accounts, &plans).is_err());
        if let Plan::KaminoLiquidity { users, .. } = &mut plans[0] {
            users.pop();
        }
        accounts.get_mut(&key(14)).unwrap()["data"]["parsed"]["info"]["owner"] = json!(key(99));
        assert!(parse(&adapter(), &accounts, &plans).is_err());
    }
}

#[tokio::test]
async fn discovery_discards_preliminary_values_and_all_three_products_share_one_final_read() {
    for case in 0..6 {
        let server = MockServer::start().await;
        let mut discovery = match case {
            0 => base(),
            1 => save_fixture().0,
            2..=4 => kliq_fixture(case - 2).0,
            _ => kliq_fixture(0).0,
        };
        if case == 0 {
            let mut b = vec![0; 200];
            b[..4].copy_from_slice(&1u32.to_le_bytes());
            pk(&mut b, 12, 99);
            pk(&mut b, 44, 42);
            let mut a = account(stake::PROGRAM, b);
            a["lamports"] = json!(2_000_000_000u64);
            discovery.insert(key(23), a);
        }
        if case == 5 {
            discovery.remove(&key(12));
            edit(discovery.get_mut(&key(24)).unwrap(), |b| pk(b, 2120, 50));
            let mut f = bytes("FarmState", 8336);
            pk(&mut f, 72, 8);
            u64at(&mut f, 7248, 200);
            u128at(&mut f, 7408, 200 * W);
            u64at(&mut f, 7440, 50);
            u128at(&mut f, 7424, 50 * W);
            let mut u = bytes("UserState", 920);
            pk(&mut u, 16, 50);
            pk(&mut u, 48, 42);
            u128at(&mut u, 408, 100 * W);
            u128at(&mut u, 424, 20 * W);
            u128at(&mut u, 448, 30 * W);
            discovery.insert(key(50), account(kliq::FARMS, f));
            discovery.insert(key(51), account(kliq::FARMS, u));
        }
        let mut final_accounts = discovery.clone();
        match case {
            0 => final_accounts.get_mut(&key(23)).unwrap()["lamports"] = json!(3_000_000_000u64),
            1 => {
                final_accounts.get_mut(&key(12)).unwrap()["data"]["parsed"]["info"]["tokenAmount"]
                    ["amount"] = json!("20000000");
                edit(final_accounts.get_mut(&key(22)).unwrap(), |b| {
                    u128at(b, 340, 70_000_000 * W)
                });
            }
            2..=4 => {
                final_accounts.get_mut(&key(12)).unwrap()["data"]["parsed"]["info"]["tokenAmount"]
                    ["amount"] = json!("200")
            }
            _ => edit(final_accounts.get_mut(&key(51)).unwrap(), |b| {
                u128at(b, 408, 200 * W)
            }),
        }
        let finals = Arc::new(AtomicUsize::new(0));
        let counter = finals.clone();
        let mut tokens = vec![json!({"id":key(1),"symbol":"A","isVerified":true})];
        if case > 1 {
            tokens.push(json!({"id":key(2),"symbol":"B","isVerified":true}));
        }
        tokens.push(json!({"id":key(8),"symbol":"RECEIPT","isVerified":true}));
        Mock::given(method("GET"))
            .and(path("/tokens/v2/tag"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(tokens)))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/price/v3")).respond_with(move |r:&Request|{
            let ids=r.url.query_pairs().find(|(k,_)|k=="ids").unwrap().1.split(',').map(str::to_owned).collect::<BTreeSet<_>>();
            assert_eq!(ids,if case==0{BTreeSet::from([SOL_MINT.to_owned()])}else{BTreeSet::from([key(1),key(2)])});
            ResponseTemplate::new(200).set_body_json(json!({key(1):{"usdPrice":2,"blockId":300},key(2):{"usdPrice":1,"blockId":300},SOL_MINT:{"usdPrice":100,"blockId":300},key(8):{"usdPrice":999,"blockId":300}}))
        }).expect(1).mount(&server).await;
        Mock::given(method("POST")).respond_with(move|r:&Request|{
            let b:Value=r.body_json().unwrap();let p=&b["params"];let minimum=|i:usize|p[i]["minContextSlot"].as_u64().unwrap_or(100);
            let reply=match b["method"].as_str().unwrap(){
                "getSlot"=>json!(300),
                "getTokenAccountsByOwner"=>json!({"context":{"slot":101},"value":if (1..=4).contains(&case)&&p[1]["programId"]==TOKEN_PROGRAM{vec![json!({"pubkey":key(12)})]}else{vec![]}}),
                "getMultipleAccounts"=>{
                    let keys=p[0].as_array().unwrap();let final_read=keys.iter().any(|k|k==CLOCK)&&keys.iter().any(|k|k==&key(42));
                    let source=if final_read{counter.fetch_add(1,Ordering::SeqCst);assert!(keys.len()<=100);&final_accounts}else{&discovery};
                    json!({"context":{"slot":if final_read{300}else{minimum(1)+1}},"value":keys.iter().map(|k|source.get(k.as_str().unwrap()).cloned().unwrap_or(Value::Null)).collect::<Vec<_>>()})
                },
                "getProgramAccounts"=>{
                    let addresses=if p[0]==stake::PROGRAM{vec![key(23)]}else if p[0]==save::PROGRAM{if p[1]["filters"][0]["dataSize"]==619{vec![key(20),key(21)]}else{vec![key(22)]}}else if p[0]==kliq::FARMS{if case==5{vec![key(51)]}else{vec![]}}else if p[0]==kliq::PROGRAM{assert_eq!(p[1]["dataSlice"]["offset"],720);vec![key(24)]}else{panic!("Unexpected program {}",p[0])};
                    json!({"context":{"slot":minimum(1)+1},"value":addresses.into_iter().filter_map(|k|discovery.get(&k).map(|a| {
                        let mut account=a.clone();
                        if p[1]["dataSlice"].is_object() {
                            let data=STANDARD.decode(a["data"][0].as_str().unwrap()).unwrap();
                            let offset=p[1]["dataSlice"]["offset"].as_u64().unwrap() as usize;
                            let length=p[1]["dataSlice"]["length"].as_u64().unwrap() as usize;
                            account["data"]=json!([STANDARD.encode(&data[offset..offset+length]),"base64"]);
                        }
                        json!({"pubkey":k,"account":account})
                    })).collect::<Vec<_>>()})
                },other=>panic!("Unexpected RPC {other}")
            };ResponseTemplate::new(200).set_body_json(json!({"result":reply}))
        }).mount(&server).await;
        let mut cfg = config(&server.uri());
        cfg.native_stake = case == 0;
        cfg.lending.save = case == 1;
        cfg.liquidity = crypto_portfolio_tui::config::LiquidityConfig {
            enabled: case >= 2,
            kamino: case >= 2,
            pumpswap: false,
            orca: false,
            meteora: false,
            raydium: false,
        };
        let mut a = Solana::new(
            cfg,
            TokenFilter {
                ignore: if case == 1 { vec![key(2)] } else { vec![] },
                ..Default::default()
            },
        )
        .unwrap();
        a.jupiter.api_url = server.uri();
        let mut state = Portfolio::default();
        assert!(
            state.apply_batch("solana", a.read_sources(100).await),
            "case {case}: {:?}",
            state.errors
        );
        assert_eq!(finals.load(Ordering::SeqCst), 1);
        assert!(state.sources.values().all(|s| s.state_cursor == Some(300)));
        assert!(
            state
                .sources
                .values()
                .filter(|s| s.source == "Wallet")
                .all(|s| s.positions.is_empty())
        );
        let expected = match case {
            0 => "300",
            1 => "170",
            2 | 3 => "7.941",
            4 => "8.821",
            _ => "9.943",
        };
        assert_eq!(
            state.total(),
            expected.parse::<Decimal>().unwrap(),
            "case {case}"
        );
        if case != 5 {
            assert!(!state.incomplete(), "case {case}");
        } else {
            assert!(state.incomplete());
        }
        state.sample();
        assert_eq!(state.history.len(), 1);
    }
}

#[tokio::test]
async fn multi_slot_accounts_preserve_stake_math_clock_validation_and_atomic_publication() {
    let server = MockServer::start().await;
    let mut accounts = base();
    accounts.insert(key(23),json!({"owner":stake::PROGRAM,"lamports":2_000_000_000u64,"data":{"parsed":{"type":"initialized","info":{"meta":{"authorized":{"withdrawer":key(42),"staker":key(99)},"rentExemptReserve":2282880,"lockup":{"unixTimestamp":0,"epoch":0,"custodian":key(0)}}}}}}));
    for i in 0u64..205 {
        let mut bytes = [0u8; 32];
        bytes[..8].copy_from_slice(&i.to_le_bytes());
        accounts.insert(bs58::encode(bytes).into_string(), Value::Null);
    }
    let expected = accounts.clone();
    Mock::given(method("POST")).respond_with(move |request:&Request| {
        let body:Vec<Value>=request.body_json().unwrap();
        let replies=body.iter().map(|entry| {
            let keys=entry["params"][0].as_array().unwrap();
            let slot=if keys.iter().any(|key| key.as_str()==Some(CLOCK)) {300} else {302};
            json!({"jsonrpc":"2.0","id":entry["id"],"result":{"context":{"slot":slot},"value":keys.iter().map(|key|expected[key.as_str().unwrap()].clone()).collect::<Vec<_>>()}})
        }).collect::<Vec<_>>();
        ResponseTemplate::new(200).set_body_json(replies)
    }).expect(1).mount(&server).await;
    let reader = Solana::new(config(&server.uri()), TokenFilter::default()).unwrap();
    let keys = accounts.keys().cloned().collect::<Vec<_>>();
    let mut result = reader.account_snapshot(&keys, 100).await.unwrap();
    assert!(result["context"]["slot"].is_null());
    assert_eq!(result["context"]["slotRange"], json!({"min":300,"max":302}));
    let plans = [Plan::Stake { address: key(23) }];
    let mut sources = reader
        .parse_wallet_snapshot(&keys, &result, 100, None)
        .unwrap();
    sources.extend(
        reader
            .parse_positions_snapshot(&keys, &result, 100, &plans, None)
            .unwrap(),
    );
    assert!(sources.iter().all(|s| s.state_cursor.is_none()
        && s.cursor == 302
        && s.freshness.contains("slots 300–302")));
    assert_eq!(
        sources
            .iter()
            .find(|s| s.source == "Native stake")
            .unwrap()
            .positions[0]
            .components[0]
            .amount,
        Decimal::from(2)
    );
    assert!(
        sources[0]
            .notices
            .iter()
            .any(|n| n.contains("not an atomic chain snapshot"))
    );
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch(
            "solana",
            sources
                .into_iter()
                .map(|s| (format!("solana/{}/{}", s.wallet, s.source), Ok(s)))
                .collect()
        )
    );
    assert_eq!(portfolio.chains["solana"].snapshot_cursor, None);
    let before = serde_json::to_value(&portfolio.sources).unwrap();
    assert!(!portfolio.apply_batch(
        "solana",
        vec![(
            "solana/refresh".into(),
            Err(anyhow::anyhow!("missing required account"))
        )]
    ));
    assert_eq!(serde_json::to_value(&portfolio.sources).unwrap(), before);
    let clock_index = keys.iter().position(|key| key == CLOCK).unwrap();
    edit(&mut result["value"][clock_index], |bytes| {
        u64at(bytes, 0, 299)
    });
    assert!(
        reader
            .parse_positions_snapshot(&keys, &result, 100, &plans, None)
            .is_err()
    );
}
