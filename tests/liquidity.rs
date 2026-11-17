//! Offline account fixtures use the published on-chain layouts. Expected values
//! exercise reserves, integer shares, fee growth, and the final-slot boundary.
use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_portfolio_tui::{
    chains::solana::{
        Solana, TOKEN_2022_PROGRAM, TOKEN_PROGRAM,
        jupiter::{Price, Prices, Registry},
        protocols::lp::{DiscoveredPosition, accounts::*},
    },
    config::{ChainConfig, LiquidityConfig, TokenFilter, Wallet},
    model::{Portfolio, SourceSnapshot},
    tracker::ChainAdapter,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

const Q: u128 = 1 << 64;
fn key(n: u8) -> String {
    bs58::encode([n; 32]).into_string()
}
fn wallet() -> Wallet {
    Wallet {
        label: "Test".into(),
        address: key(42),
    }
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
        lending: crypto_portfolio_tui::config::LendingConfig {
            juplend: false,
            project0: false,
            save: false,
        },
        liquidity: LiquidityConfig {
            kamino: false,
            ..Default::default()
        },
        jupiter: crypto_portfolio_tui::config::JupiterConfig {
            nav_fallback: false,
            ..Default::default()
        },
        wallets: vec![wallet()],
    }
}
fn registry() -> Registry {
    Registry::parse(&json!([
        {"id":key(1),"symbol":"A","isVerified":true},
        {"id":key(2),"symbol":"B","isVerified":true},
        // A provider may price a receipt; it must still be replaced by the LP.
        {"id":key(8),"symbol":"RECEIPT","isVerified":true}
    ]))
    .unwrap()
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
                usd: Decimal::from(3),
                block_id: 300,
            },
        ),
        (
            key(8),
            Price {
                provenance: None,
                usd: Decimal::from(999),
                block_id: 300,
            },
        ),
    ])
}
fn put(data: &mut [u8], at: usize, bytes: &[u8]) {
    data[at..at + bytes.len()].copy_from_slice(bytes);
}
fn pk(data: &mut [u8], at: usize, n: u8) {
    put(data, at, &[n; 32]);
}
fn u64_at(data: &mut [u8], at: usize, n: u64) {
    put(data, at, &n.to_le_bytes());
}
fn u128_at(data: &mut [u8], at: usize, n: u128) {
    put(data, at, &n.to_le_bytes());
}
fn i32_at(data: &mut [u8], at: usize, n: i32) {
    put(data, at, &n.to_le_bytes());
}
fn bytes(name: &str, size: usize) -> Vec<u8> {
    let mut b = vec![0; size];
    if !name.is_empty() {
        put(&mut b, 0, &discriminator(name));
    }
    b
}
fn account(program: &str, data: Vec<u8>) -> Value {
    json!({"owner":program,"lamports":1,"data":[STANDARD.encode(data),"base64"]})
}
fn token(mint: &str, owner: &str, amount: u64, decimals: u8) -> Value {
    json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"account","info":{
        "mint":mint,"owner":owner,"tokenAmount":{"amount":amount.to_string(),"decimals":decimals,"uiAmount":9999999}
    }}}})
}
fn mint(decimals: u8, authority: Option<&str>) -> Value {
    json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"mint","info":{"decimals":decimals,"supply":"1","mintAuthority":authority}}}})
}
fn change_bytes(account: &mut Value, edit: impl FnOnce(&mut [u8])) {
    let mut raw = STANDARD
        .decode(account["data"][0].as_str().unwrap())
        .unwrap();
    edit(&mut raw);
    account["data"][0] = json!(STANDARD.encode(raw));
}

struct Fixture {
    accounts: BTreeMap<String, Value>,
    plan: DiscoveredPosition,
}
impl Fixture {
    fn new(protocol: Protocol, pool: Vec<u8>, position: Option<Vec<u8>>) -> Self {
        let address = if position.is_some() { key(13) } else { key(11) };
        let plan = DiscoveredPosition {
            protocol,
            program: protocol.program().into(),
            address: address.clone(),
            pool: key(11),
            receipt: if protocol == Protocol::Dlmm {
                None
            } else {
                Some(key(8))
            },
            bundle: None,
        };
        let mut accounts = BTreeMap::from([
            (
                wallet().address,
                json!({"lamports":0,"owner":"11111111111111111111111111111111"}),
            ),
            (key(1), mint(2, None)),
            (key(2), mint(3, None)),
            (key(11), account(protocol.program(), pool)),
        ]);
        if let Some(position) = position {
            accounts.insert(address, account(protocol.program(), position));
        }
        if protocol != Protocol::Dlmm {
            let amount = if matches!(
                protocol,
                Protocol::PumpSwap | Protocol::RayCp | Protocol::RayAmm
            ) {
                100
            } else {
                1
            };
            accounts.insert(
                key(12),
                token(
                    &key(8),
                    &wallet().address,
                    amount,
                    if amount == 1 { 0 } else { 9 },
                ),
            );
        }
        Self { accounts, plan }
    }
    fn constant(protocol: Protocol) -> Self {
        let mut pool = match protocol {
            Protocol::PumpSwap => bytes("Pool", 287),
            Protocol::RayCp => bytes("PoolState", 637),
            Protocol::RayAmm => bytes("", 752),
            _ => unreachable!(),
        };
        match protocol {
            Protocol::PumpSwap => {
                for (at, n) in [(43, 1), (75, 2), (107, 8), (139, 14), (171, 15)] {
                    pk(&mut pool, at, n);
                }
                u64_at(&mut pool, 203, 1000);
                u64_at(&mut pool, 271, 300);
                u64_at(&mut pool, 279, 700);
                // Negative virtual reserves must never be parsed as an unsigned balance.
                put(&mut pool, 245, &(-1000i128).to_le_bytes());
            }
            Protocol::RayCp => {
                for (at, n) in [(72, 14), (104, 15), (136, 8), (168, 1), (200, 2)] {
                    pk(&mut pool, at, n);
                }
                u64_at(&mut pool, 333, 1000);
                for (at, n) in [
                    (341, 100),
                    (349, 300),
                    (357, 200),
                    (365, 700),
                    (397, 300),
                    (405, 1000),
                ] {
                    u64_at(&mut pool, at, n);
                }
            }
            Protocol::RayAmm => {
                u64_at(&mut pool, 0, 1);
                for (at, n) in [
                    (336, 14),
                    (368, 15),
                    (400, 1),
                    (432, 2),
                    (464, 8),
                    (496, 16),
                    (528, 78),
                    (560, 77),
                ] {
                    pk(&mut pool, at, n);
                }
                u64_at(&mut pool, 192, 1000);
                u64_at(&mut pool, 200, 2000);
                u64_at(&mut pool, 720, 1000);
            }
            _ => unreachable!(),
        }
        let mut result = Self::new(protocol, pool, None);
        result
            .accounts
            .insert(key(14), token(&key(1), &key(11), 10000, 2));
        result
            .accounts
            .insert(key(15), token(&key(2), &key(11), 20000, 3));
        if protocol == Protocol::RayAmm {
            let mut orders = vec![0; 3228];
            put(&mut orders, 0, b"serum");
            pk(&mut orders, 13, 78);
            u64_at(&mut orders, 85, 2000);
            u64_at(&mut orders, 101, 4000);
            result.accounts.insert(key(16), account(&key(77), orders));
        }
        result
    }
    fn concentrated(protocol: Protocol) -> Self {
        let orca = protocol == Protocol::Orca;
        let mut pool = bytes(
            if orca { "Whirlpool" } else { "PoolState" },
            if orca { 653 } else { 1544 },
        );
        let mut position = bytes(
            if orca {
                "Position"
            } else {
                "PersonalPositionState"
            },
            if orca { 216 } else { 281 },
        );
        if orca {
            put(&mut pool, 41, &1u16.to_le_bytes());
            u128_at(&mut pool, 65, Q);
            pk(&mut pool, 101, 1);
            pk(&mut pool, 181, 2);
            u128_at(&mut pool, 165, 3 * Q);
            u128_at(&mut pool, 245, 5 * Q);
            pk(&mut position, 8, 11);
            pk(&mut position, 40, 8);
            u128_at(&mut position, 72, 1000);
            i32_at(&mut position, 88, -100);
            i32_at(&mut position, 92, 100);
            u64_at(&mut position, 112, 7);
            u64_at(&mut position, 136, 11);
        } else {
            pk(&mut pool, 73, 1);
            pk(&mut pool, 105, 2);
            put(&mut pool, 235, &1u16.to_le_bytes());
            u128_at(&mut pool, 253, Q);
            u128_at(&mut pool, 277, 3 * Q);
            u128_at(&mut pool, 293, 5 * Q);
            pk(&mut position, 9, 8);
            pk(&mut position, 41, 11);
            i32_at(&mut position, 73, -100);
            i32_at(&mut position, 77, 100);
            u128_at(&mut position, 81, 1000);
            u64_at(&mut position, 129, 7);
            u64_at(&mut position, 137, 11);
        }
        let mut result = Self::new(protocol, pool, Some(position));
        for (tick, growth) in [(-100i32, [Q, Q]), (100, [Q, 2 * Q])] {
            let array_start = if orca {
                tick.div_euclid(88) * 88
            } else {
                tick.div_euclid(60) * 60
            };
            let address = tick_address(protocol, protocol.program(), &key(11), tick, 1).unwrap();
            let mut array = bytes(
                if orca { "TickArray" } else { "TickArrayState" },
                if orca { 9988 } else { 10240 },
            );
            let at = if orca {
                i32_at(&mut array, 8, array_start);
                pk(&mut array, 9956, 11);
                let at = 12 + (tick - array_start) as usize * 113;
                array[at] = 1;
                at + 33
            } else {
                pk(&mut array, 8, 11);
                i32_at(&mut array, 40, array_start);
                let at = 44 + (tick - array_start) as usize * 168;
                i32_at(&mut array, at, tick);
                at + 36
            };
            u128_at(&mut array, at, growth[0]);
            u128_at(&mut array, at + 16, growth[1]);
            result
                .accounts
                .insert(address, account(protocol.program(), array));
        }
        result
    }
    fn dlmm() -> Self {
        let mut pool = bytes("LbPair", 904);
        pk(&mut pool, 88, 1);
        pk(&mut pool, 120, 2);
        let mut position = bytes("PositionV2", 8120);
        pk(&mut position, 8, 11);
        pk(&mut position, 40, 42);
        i32_at(&mut position, 7912, -1);
        i32_at(&mut position, 7916, 0);
        for i in 0..2 {
            u128_at(&mut position, 72 + i * 16, 2 * Q);
            u128_at(&mut position, 4552 + i * 48, Q);
            u128_at(&mut position, 4568 + i * 48, 2 * Q);
            u64_at(&mut position, 4584 + i * 48, 1);
            u64_at(&mut position, 4592 + i * 48, 2);
        }
        let mut result = Self::new(Protocol::Dlmm, pool, Some(position));
        for bin in [-1i32, 0] {
            let index = i64::from(bin.div_euclid(70));
            let address = pda(
                DLMM,
                &[
                    b"bin_array",
                    &key_bytes(&key(11)).unwrap(),
                    &index.to_le_bytes(),
                ],
            )
            .unwrap();
            let mut array = bytes("BinArray", 10136);
            put(&mut array, 8, &index.to_le_bytes());
            pk(&mut array, 24, 11);
            let at = 56 + bin.rem_euclid(70) as usize * 144;
            u64_at(&mut array, at, 1000);
            u64_at(&mut array, at + 8, 2000);
            u128_at(&mut array, at + 32, 10 * Q);
            u128_at(&mut array, at + 80, 4 * Q);
            u128_at(&mut array, at + 96, 6 * Q);
            result.accounts.insert(address, account(DLMM, array));
        }
        result
    }
    fn damm(compounding: bool) -> Self {
        let mut pool = bytes("Pool", 1112);
        pk(&mut pool, 168, 1);
        pk(&mut pool, 200, 2);
        u128_at(&mut pool, 360, 10000 * Q);
        u128_at(&mut pool, 424, Q / 2);
        u128_at(&mut pool, 440, 2 * Q);
        u128_at(&mut pool, 456, Q);
        // 256-bit fee accumulators, the lower 128 bits hold these checkpoints.
        u128_at(&mut pool, 488, 2 * Q);
        u128_at(&mut pool, 520, 3 * Q);
        if compounding {
            pool[484] = 2;
            pool[696] = 1;
            u64_at(&mut pool, 680, 10000);
            u64_at(&mut pool, 688, 20000);
        }
        let mut position = bytes("Position", 408);
        pk(&mut position, 8, 11);
        pk(&mut position, 40, 8);
        u128_at(&mut position, 152, 1000 * Q);
        u128_at(&mut position, 168, 500 * Q);
        u64_at(&mut position, 136, 7);
        u64_at(&mut position, 144, 11);
        let mut result = Self::new(Protocol::Damm, pool, Some(position));
        result.accounts.get_mut(&key(12)).unwrap()["owner"] = json!(TOKEN_2022_PROGRAM);
        result
    }
    fn parse_with(
        &self,
        adapter: &Solana,
        registry: &Registry,
    ) -> anyhow::Result<Vec<SourceSnapshot>> {
        let keys: Vec<_> = self.accounts.keys().cloned().collect();
        let result =
            json!({"context":{"slot":300},"value":self.accounts.values().collect::<Vec<_>>()});
        adapter.parse_liquidity_snapshot(
            &keys,
            &result,
            100,
            std::slice::from_ref(&self.plan),
            Some(registry),
        )
    }
    fn priced(&self) -> Vec<SourceSnapshot> {
        let adapter =
            Solana::new(config("https://example.com".into()), TokenFilter::default()).unwrap();
        let mut sources = self.parse_with(&adapter, &registry()).unwrap();
        for source in &mut sources {
            if source.source == "Wallet" {
                adapter.value_wallet(source, &prices(), 300);
            } else {
                adapter.value_liquidity(source, &prices(), 300);
            }
        }
        sources
    }
}

#[test]
fn fungible_lp_uses_pool_supply_subtracts_unowned_fees_and_counts_receipt_once() {
    for (protocol, amounts, total) in [
        (Protocol::PumpSwap, ["10", "1.9"], "25.7"),
        (Protocol::RayCp, ["9.4", "1.8"], "24.2"),
        (Protocol::RayAmm, ["11", "2.2"], "28.6"),
    ] {
        let sources = Fixture::constant(protocol).priced();
        assert!(
            sources
                .iter()
                .find(|s| s.source == "Wallet")
                .unwrap()
                .positions
                .is_empty()
        );
        let source = sources
            .iter()
            .find(|s| s.source == protocol.label())
            .unwrap();
        let lp = &source.positions[0];
        assert_eq!(source.state_cursor, Some(300));
        assert_eq!(
            lp.components
                .iter()
                .map(|c| c.amount.normalize().to_string())
                .collect::<Vec<_>>(),
            amounts
        );
        assert_eq!(lp.net_usd.unwrap(), total.parse::<Decimal>().unwrap());
        let mut state = Portfolio::default();
        assert!(
            state.apply_batch(
                "solana",
                sources
                    .into_iter()
                    .map(|s| (format!("solana/{}/{}", s.wallet, s.source), Ok(s)))
                    .collect()
            )
        );
        state.sample();
        assert_eq!(state.total(), total.parse::<Decimal>().unwrap());
        assert_eq!(state.history.len(), 1);
    }
}

#[test]
fn concentrated_positions_include_in_range_fee_growth_and_match_orca_official_quote() {
    let quote =
        orca_whirlpools_core::decrease_liquidity_quote(1000, 0, Q, -100, 100, None, None).unwrap();
    assert_eq!([quote.token_est_a, quote.token_est_b], [4, 4]);
    for protocol in [Protocol::Orca, Protocol::RayClmm] {
        let sources = Fixture::concentrated(protocol).priced();
        let lp = &sources
            .iter()
            .find(|s| s.source == protocol.label())
            .unwrap()
            .positions[0];
        let amounts: Vec<_> = lp
            .components
            .iter()
            .map(|c| c.amount.normalize().to_string())
            .collect();
        assert_eq!(amounts, ["0.04", "0.004", "10.07", "2.011"]);
        assert_eq!(lp.net_usd.unwrap(), "26.265".parse::<Decimal>().unwrap());
    }
}

#[test]
fn empty_clmm_liquidity_still_values_pending_fees_without_tick_arrays() {
    for protocol in [Protocol::Orca, Protocol::RayClmm] {
        let mut fixture = Fixture::concentrated(protocol);
        change_bytes(fixture.accounts.get_mut(&key(13)).unwrap(), |b| {
            u128_at(b, if protocol == Protocol::Orca { 72 } else { 81 }, 0)
        });
        fixture.accounts.retain(|k, _| {
            [wallet().address, key(1), key(2), key(11), key(12), key(13)].contains(k)
        });
        let sources = fixture.priced();
        let lp = &sources
            .iter()
            .find(|s| s.source == protocol.label())
            .unwrap()
            .positions[0];
        assert_eq!(
            lp.components
                .iter()
                .map(|c| c.kind.as_str())
                .collect::<Vec<_>>(),
            ["fees", "fees"]
        );
        assert_eq!(lp.net_usd.unwrap(), "0.173".parse::<Decimal>().unwrap());
    }
}

#[test]
fn dlmm_extended_positions_read_the_additional_bin_and_fee_data() {
    let mut fixture = Fixture::dlmm();
    let mut raw = STANDARD
        .decode(fixture.accounts[&key(13)]["data"][0].as_str().unwrap())
        .unwrap();
    raw.resize(8120 + 112, 0);
    i32_at(&mut raw, 7916, 69);
    u128_at(&mut raw, 8120, Q);
    u128_at(&mut raw, 8120 + 64, Q);
    u128_at(&mut raw, 8120 + 80, 2 * Q);
    u64_at(&mut raw, 8120 + 96, 1);
    u64_at(&mut raw, 8120 + 104, 2);
    fixture.accounts.insert(key(13), account(DLMM, raw));
    let array = pda(
        DLMM,
        &[
            b"bin_array",
            &key_bytes(&key(11)).unwrap(),
            &0i64.to_le_bytes(),
        ],
    )
    .unwrap();
    change_bytes(fixture.accounts.get_mut(&array).unwrap(), |b| {
        let at = 56 + 69 * 144;
        u64_at(b, at, 5000);
        u64_at(b, at + 8, 10000);
        u128_at(b, at + 32, 10 * Q);
        u128_at(b, at + 80, 4 * Q);
        u128_at(b, at + 96, 6 * Q);
    });
    let sources = fixture.priced();
    let lp = &sources
        .iter()
        .find(|s| s.source == "Meteora DLMM")
        .unwrap()
        .positions[0];
    assert_eq!(
        lp.components
            .iter()
            .map(|c| c.amount.normalize().to_string())
            .collect::<Vec<_>>(),
        ["9", "1.8", "0.18", "0.026"]
    );
}

#[test]
fn orca_dynamic_arrays_immutable_deployment_and_bundled_position_receipts_are_supported() {
    let mut fixture = Fixture::concentrated(Protocol::Orca);
    let old_keys: Vec<_> = fixture
        .accounts
        .keys()
        .filter(|k| ![wallet().address, key(1), key(2), key(11), key(12), key(13)].contains(k))
        .cloned()
        .collect();
    for tick in [-100, 100] {
        let old = tick_address(Protocol::Orca, ORCA, &key(11), tick, 1).unwrap();
        let old_data = STANDARD
            .decode(fixture.accounts[&old]["data"][0].as_str().unwrap())
            .unwrap();
        let start = i32::from_le_bytes(old_data[8..12].try_into().unwrap());
        let index = (tick - start) as usize;
        let mut dynamic = bytes("DynamicTickArray", 60);
        i32_at(&mut dynamic, 8, start);
        pk(&mut dynamic, 12, 11);
        u128_at(&mut dynamic, 44, 1u128 << index);
        for i in 0..88 {
            if i == index {
                dynamic.extend_from_slice(&old_data[12 + i * 113..12 + (i + 1) * 113]);
            } else {
                dynamic.push(0);
            }
        }
        let address = tick_address(Protocol::Orca, ORCA_IMMUTABLE, &key(11), tick, 1).unwrap();
        fixture
            .accounts
            .insert(address, account(ORCA_IMMUTABLE, dynamic));
    }
    for k in old_keys {
        fixture.accounts.remove(&k);
    }
    fixture.plan.program = ORCA_IMMUTABLE.into();
    for k in [key(11), key(13)] {
        fixture.accounts.get_mut(&k).unwrap()["owner"] = json!(ORCA_IMMUTABLE);
    }
    let sources = fixture.priced();
    assert_eq!(
        sources
            .iter()
            .find(|s| s.source == "Orca")
            .unwrap()
            .positions[0]
            .net_usd
            .unwrap(),
        "26.265".parse::<Decimal>().unwrap()
    );
    let mut bundle = bytes("PositionBundle", 72);
    pk(&mut bundle, 8, 8);
    bundle[40] = 1 << 3;
    fixture
        .accounts
        .insert(key(17), account(ORCA_IMMUTABLE, bundle));
    fixture.plan.bundle = Some((key(17), 3));
    let sources = fixture.priced();
    assert_eq!(
        sources
            .iter()
            .find(|s| s.source == "Orca")
            .unwrap()
            .positions[0]
            .net_usd
            .unwrap(),
        "26.265".parse::<Decimal>().unwrap()
    );
    change_bytes(fixture.accounts.get_mut(&key(17)).unwrap(), |b| b[40] = 0);
    assert!(fixture.priced().iter().all(|s| s.positions.is_empty()));
    // Public known-answer vectors from Orca's SDK verify both program addresses.
    assert_eq!(
        pda(
            ORCA,
            &[
                b"position",
                &key_bytes("6sf6fSK6tTubFA2LMCeTzt4c6DeNVyA6WpDDgtWs7a5p").unwrap()
            ]
        )
        .unwrap(),
        "2EtH4ZZStW8Ffh2CbbW4baekdtWgPLcBXfYQ6FRmMVsq"
    );
    assert_eq!(
        pda(
            ORCA_IMMUTABLE,
            &[
                b"position",
                &key_bytes("6LdmNS8p3qLYrGcPeYby6zHRvZPq7cYDZTiBXCC3FNDs").unwrap()
            ]
        )
        .unwrap(),
        "28nFQJH8FHYxUvXc5orSZzcjmzWoByvzfBwi75Ep3f9u"
    );
}

#[test]
fn dlmm_negative_bin_indices_use_exact_shares_and_current_claimable_fees() {
    let sources = Fixture::dlmm().priced();
    let source = sources.iter().find(|s| s.source == "Meteora DLMM").unwrap();
    assert!(source.notices.is_empty());
    let lp = &source.positions[0];
    assert_eq!(
        lp.components
            .iter()
            .map(|c| c.amount.normalize().to_string())
            .collect::<Vec<_>>(),
        ["4", "0.8", "0.14", "0.02"]
    );
    assert_eq!(lp.net_usd.unwrap(), "10.74".parse::<Decimal>().unwrap());
}

#[test]
fn damm_v2_handles_scaled_liquidity_compounding_and_permanent_fee_rights() {
    for (compound, expected) in [(false, ["7.5", "0.75"]), (true, ["15", "3"])] {
        let mut fixture = Fixture::damm(compound);
        let sources = fixture.priced();
        let lp = &sources
            .iter()
            .find(|s| s.source == "Meteora DAMM v2")
            .unwrap()
            .positions[0];
        assert_eq!(
            lp.components[..2]
                .iter()
                .map(|c| c.amount.normalize().to_string())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(lp.components[2].amount, "30.07".parse::<Decimal>().unwrap());
        assert_eq!(lp.components[3].amount, "4.511".parse::<Decimal>().unwrap());
        change_bytes(fixture.accounts.get_mut(&key(13)).unwrap(), |b| {
            u128_at(b, 184, 500 * Q)
        });
        let sources = fixture.priced();
        let source = sources
            .iter()
            .find(|s| s.source == "Meteora DAMM v2")
            .unwrap();
        let lp = &source.positions[0];
        assert_eq!(
            lp.components[..2]
                .iter()
                .map(|c| c.amount.normalize().to_string())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(lp.components[2].amount, "40.07".parse::<Decimal>().unwrap());
        assert_eq!(lp.components[3].amount, "6.011".parse::<Decimal>().unwrap());
        assert!(
            source
                .notices
                .iter()
                .any(|n| n.contains("permanently locked"))
        );
    }
}

#[test]
fn missing_or_untrusted_underlying_never_becomes_a_zero_or_guessed_lp_price() {
    let fixture = Fixture::constant(Protocol::PumpSwap);
    let adapter =
        Solana::new(config("https://example.com".into()), TokenFilter::default()).unwrap();
    for untrusted in [false, true] {
        let mut registry = registry();
        let mut prices = prices();
        if untrusted {
            registry.tokens.remove(&key(2));
        } else {
            prices.remove(&key(2));
        }
        let mut sources = fixture.parse_with(&adapter, &registry).unwrap();
        let source = sources.iter_mut().find(|s| s.source == "PumpSwap").unwrap();
        adapter.value_liquidity(source, &prices, 300);
        assert!(source.positions[0].net_usd.is_none());
        assert!(!source.notices.is_empty());
    }
}

#[test]
fn transferred_closed_or_wrongly_owned_positions_are_not_attributed_to_the_wallet() {
    let adapter =
        Solana::new(config("https://example.com".into()), TokenFilter::default()).unwrap();
    for protocol in [Protocol::Orca, Protocol::Damm, Protocol::Dlmm] {
        let mut fixture = match protocol {
            Protocol::Orca => Fixture::concentrated(protocol),
            Protocol::Damm => Fixture::damm(false),
            _ => Fixture::dlmm(),
        };
        if protocol == Protocol::Dlmm {
            change_bytes(fixture.accounts.get_mut(&key(13)).unwrap(), |b| {
                pk(b, 40, 43)
            });
        } else {
            fixture.accounts.get_mut(&key(12)).unwrap()["data"]["parsed"]["info"]["owner"] =
                json!(key(43));
        }
        let sources = fixture.parse_with(&adapter, &registry()).unwrap();
        assert!(sources.iter().all(|s| s.positions.is_empty()));
        fixture.accounts.insert(key(13), Value::Null);
        assert!(
            fixture
                .parse_with(&adapter, &registry())
                .unwrap()
                .iter()
                .all(|s| s.positions.is_empty())
        );
    }
}

#[test]
fn selected_lp_details_show_principal_fees_and_full_underlying_mints() {
    let sources = Fixture::concentrated(Protocol::Orca).priced();
    let mut state = Portfolio::default();
    assert!(
        state.apply_batch(
            "solana",
            sources
                .into_iter()
                .map(|s| (format!("solana/{}/{}", s.wallet, s.source), Ok(s)))
                .collect()
        )
    );
    state.sample();
    for (width, height) in [(70, 23), (100, 30), (140, 42), (160, 42)] {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        let mut view = crypto_portfolio_tui::ui::View {
            focus: crypto_portfolio_tui::ui::Focus::Protocol,
            ..Default::default()
        };
        view.protocol_table.select(Some(0));
        terminal
            .draw(|frame| {
                crypto_portfolio_tui::ui::draw(
                    frame,
                    &state,
                    &mut view,
                    &Default::default(),
                    &Default::default(),
                    false,
                )
            })
            .unwrap();
        if width == 140 {
            // Details keep a fixed viewport; all legs and mints remain
            // accessible by scrolling without shrinking the protocol table.
            let mut text = String::new();
            for scroll in [0, 4, 8, 12] {
                view.details_scroll = scroll;
                terminal
                    .draw(|frame| {
                        crypto_portfolio_tui::ui::draw(
                            frame,
                            &state,
                            &mut view,
                            &Default::default(),
                            &Default::default(),
                            false,
                        )
                    })
                    .unwrap();
                let page = terminal
                    .backend()
                    .buffer()
                    .content
                    .chunks(width as usize)
                    .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                text.push_str(&page);
                text.push('\n');
            }
            assert!(text.contains("principal 0.04 A"));
            assert!(text.contains("fees 10.07 A"));
            assert!(text.contains("fees 2.011 B"));
            assert!(text.contains(&key(1)));
            assert!(text.contains(&key(2)));
            assert!(text.contains("state slot 300"));
        }
    }
}

#[test]
fn independent_on_chain_lp_slots_commit_without_claiming_one_shared_state() {
    let sources = Fixture::constant(Protocol::PumpSwap).priced();
    let mut state = Portfolio::default();
    let batch = |sources: Vec<SourceSnapshot>| {
        sources
            .into_iter()
            .map(|s| (format!("solana/{}/{}", s.wallet, s.source), Ok(s)))
            .collect()
    };
    assert!(state.apply_batch("solana", batch(sources.clone())));
    let total = state.total();
    let mut changed = sources;
    let lp = changed.iter_mut().find(|s| s.source == "PumpSwap").unwrap();
    lp.state_cursor = Some(301);
    lp.cursor = 301;
    lp.freshness = lp.freshness.replace("slot 300", "slot 301");
    lp.positions[0].net_usd = Some(Decimal::from(999));
    assert!(state.apply_batch("solana", batch(changed)));
    assert_ne!(state.total(), total);
    assert_eq!(state.chains["solana"].snapshot_cursor, None);
    assert!(state.errors.is_empty());
}

#[tokio::test]
async fn a_large_wallet_and_lp_inventory_publishes_one_shared_slot_and_one_history_sample() {
    let server = MockServer::start().await;
    let mut fixture = Fixture::constant(Protocol::PumpSwap);
    fixture.accounts.insert(key(8), mint(9, Some(&key(11))));
    let mut token_keys = vec![key(12)];
    for n in 100..250u8 {
        fixture
            .accounts
            .insert(key(n), token(&key(1), &wallet().address, 100, 2));
        token_keys.push(key(n));
    }
    let discovery = fixture.accounts;
    let mut final_accounts = discovery.clone();
    final_accounts.insert(key(14), token(&key(1), &key(11), 11000, 2));
    let batches = Arc::new(AtomicUsize::new(0));
    let count = batches.clone();
    Mock::given(method("GET")).and(path("/tokens/v2/tag")).respond_with(ResponseTemplate::new(200).set_body_json(json!([
        {"id":key(1),"symbol":"A","isVerified":true}, {"id":key(2),"symbol":"B","isVerified":true}, {"id":key(8),"symbol":"RECEIPT","isVerified":true}
    ]))).expect(1).mount(&server).await;
    Mock::given(method("GET"))
        .and(path("/price/v3"))
        .respond_with(|r: &Request| {
            let ids = r
                .url
                .query_pairs()
                .find(|(key, _)| key == "ids")
                .unwrap()
                .1
                .split(',')
                .map(str::to_owned)
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(ids, std::collections::BTreeSet::from([key(1), key(2)]));
            ResponseTemplate::new(200).set_body_json(
                json!({key(1):{"usdPrice":2,"blockId":300},key(2):{"usdPrice":3,"blockId":300}}),
            )
        })
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST")).respond_with(move|r:&Request| {
        let body:Value=r.body_json().unwrap();
        if let Some(entries)=body.as_array() {
            count.fetch_add(1,Ordering::SeqCst);assert_eq!(entries.len(),2);
            return ResponseTemplate::new(200).set_body_json(json!(entries.iter().rev().map(|r| {
                let keys=r["params"][0].as_array().unwrap();assert!(keys.len()<=100);
                json!({"id":r["id"],"result":{"context":{"slot":300},"value":keys.iter().map(|k|final_accounts.get(k.as_str().unwrap()).cloned().unwrap_or(Value::Null)).collect::<Vec<_>>()}})
            }).collect::<Vec<_>>()));
        }
        let p=&body["params"];
        let result=match body["method"].as_str().unwrap() {
            "getSlot"=>json!(300),
            "getTokenAccountsByOwner"=>json!({"context":{"slot":101},"value":if p[1]["programId"]==TOKEN_PROGRAM{token_keys.iter().map(|key|json!({"pubkey":key})).collect::<Vec<_>>()}else{vec![]}}),
            "getMultipleAccounts"=>json!({"context":{"slot":p[1]["minContextSlot"].as_u64().unwrap()+1},"value":p[0].as_array().unwrap().iter().map(|k|discovery.get(k.as_str().unwrap()).cloned().unwrap_or(Value::Null)).collect::<Vec<_>>()}),
            other=>panic!("Unexpected RPC {other}"),
        };
        ResponseTemplate::new(200).set_body_json(json!({"result":result}))
    }).mount(&server).await;
    let mut config = config(server.uri());
    config.liquidity = LiquidityConfig {
        enabled: true,
        pumpswap: true,
        orca: false,
        meteora: false,
        raydium: false,
        kamino: false,
    };
    let mut a = Solana::new(config, TokenFilter::default()).unwrap();
    a.jupiter.api_url = server.uri();
    let mut state = Portfolio::default();
    assert!(
        state.apply_batch("solana", a.read_sources(100).await),
        "{:?}",
        state.errors
    );
    assert_eq!(batches.load(Ordering::SeqCst), 1);
    assert!(state.sources.values().all(|s| s.state_cursor == Some(300)));
    assert_eq!(state.total(), "327.7".parse::<Decimal>().unwrap());
    let wallet = state
        .sources
        .values()
        .find(|s| s.source == "Wallet")
        .unwrap();
    assert_eq!(wallet.positions.len(), 1);
    assert_eq!(wallet.positions[0].mint, Some(key(1)));
    state.sample();
    assert_eq!(state.history.len(), 1);
    assert!(!state.incomplete());
}

#[test]
fn missing_changed_or_malformed_dependencies_reject_the_whole_snapshot() {
    let adapter =
        Solana::new(config("https://example.com".into()), TokenFilter::default()).unwrap();
    let mut fixture = Fixture::constant(Protocol::PumpSwap);
    fixture.accounts.remove(&key(14));
    assert!(fixture.parse_with(&adapter, &registry()).is_err());
    let mut fixture = Fixture::constant(Protocol::PumpSwap);
    change_bytes(fixture.accounts.get_mut(&key(11)).unwrap(), |b| {
        pk(b, 43, 99)
    });
    assert!(fixture.parse_with(&adapter, &registry()).is_err());
    let mut fixture = Fixture::concentrated(Protocol::Orca);
    fixture.accounts.get_mut(&key(13)).unwrap()["owner"] = json!(key(99));
    assert!(fixture.parse_with(&adapter, &registry()).is_err());
}

#[tokio::test]
async fn spam_mint_authorities_and_funded_empty_position_pdas_do_not_create_lp_positions_or_break_discovery()
 {
    let server = MockServer::start().await;
    let mut fixture = Fixture::constant(Protocol::PumpSwap);
    fixture.accounts.insert(key(8), mint(9, Some(&key(11))));
    fixture
        .accounts
        .insert(key(11), account(PUMP, bytes("GlobalConfig", 256)));
    fixture.accounts.insert(key(30), mint(0, None));
    fixture
        .accounts
        .insert(key(31), token(&key(30), &wallet().address, 1, 0));
    fixture.accounts.insert(
        key(32),
        mint(
            9,
            Some(&pda(RAY_CP, &[b"vault_and_lp_mint_auth_seed"]).unwrap()),
        ),
    );
    fixture
        .accounts
        .insert(key(33), token(&key(32), &wallet().address, 10, 9));
    let funded_pda = pda(ORCA, &[b"position", &key_bytes(&key(30)).unwrap()]).unwrap();
    fixture.accounts.insert(
        funded_pda,
        json!({"owner":"11111111111111111111111111111111","lamports":1000,"data":["","base64"]}),
    );
    let accounts = fixture.accounts;
    Mock::given(method("POST")).respond_with(move|request:&Request| {
        let body:Value=request.body_json().unwrap();let p=&body["params"];
        let response=match body["method"].as_str().unwrap() {
            "getTokenAccountsByOwner"=>json!({"context":{"slot":101},"value":if p[1]["programId"]==TOKEN_PROGRAM {vec![json!({"pubkey":key(12)}),json!({"pubkey":key(31)}),json!({"pubkey":key(33)})]}else{vec![]}}),
            "getProgramAccounts"=>json!({"context":{"slot":p[1]["minContextSlot"].as_u64().unwrap()+1},"value":[]}),
            "getMultipleAccounts"=>json!({"context":{"slot":p[1]["minContextSlot"].as_u64().unwrap()+1},"value":p[0].as_array().unwrap().iter().map(|k|accounts.get(k.as_str().unwrap()).cloned().unwrap_or(Value::Null)).collect::<Vec<_>>()}),
            _=>panic!("Unexpected RPC"),
        };
        ResponseTemplate::new(200).set_body_json(json!({"result":response}))
    }).mount(&server).await;
    let adapter = Solana::new(config(server.uri()), TokenFilter::default()).unwrap();
    let sources = adapter
        .wallets_and_liquidity(100, Some(&registry()))
        .await
        .unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].source, "Wallet");
    assert_eq!(sources[0].positions.len(), 3);
}

#[tokio::test]
async fn lagging_rpc_nodes_retry_the_same_minimum_slot_and_stop_after_four_attempts() {
    for succeeds in [true, false] {
        let server = MockServer::start().await;
        let count = Arc::new(AtomicUsize::new(0));
        let attempts = count.clone();
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                let body: Value = request.body_json().unwrap();
                assert_eq!(body["params"][1]["minContextSlot"], 300);
                let n = attempts.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(if succeeds && n == 1 {
                    json!({"result":{"context":{"slot":300},"value":[]}})
                } else {
                    json!({"error":{"code":-32016,"message":"minimum context slot not reached"}})
                })
            })
            .mount(&server)
            .await;
        let adapter = Solana::new(config(server.uri()), TokenFilter::default()).unwrap();
        let result = adapter
            .rpc("getMultipleAccounts", json!([[],{"minContextSlot":300}]))
            .await;
        assert_eq!(result.is_ok(), succeeds);
        assert_eq!(count.load(Ordering::SeqCst), if succeeds { 2 } else { 4 });
    }
}

#[tokio::test]
async fn rpc_discovery_finds_all_supported_position_models() {
    for protocol in [
        Protocol::PumpSwap,
        Protocol::RayCp,
        Protocol::RayAmm,
        Protocol::Orca,
        Protocol::RayClmm,
        Protocol::Dlmm,
        Protocol::Damm,
    ] {
        let server = MockServer::start().await;
        let mut fixture = match protocol {
            Protocol::PumpSwap | Protocol::RayCp | Protocol::RayAmm => Fixture::constant(protocol),
            Protocol::Orca | Protocol::RayClmm => Fixture::concentrated(protocol),
            Protocol::Dlmm => Fixture::dlmm(),
            Protocol::Damm => Fixture::damm(false),
        };
        if matches!(
            protocol,
            Protocol::Orca | Protocol::RayClmm | Protocol::Damm
        ) {
            let address = pda(
                protocol.program(),
                &[b"position", &key_bytes(&key(8)).unwrap()],
            )
            .unwrap();
            let state = fixture.accounts.remove(&key(13)).unwrap();
            fixture.accounts.insert(address.clone(), state);
            fixture.plan.address = address;
        }
        let authority = match protocol {
            Protocol::PumpSwap => key(11),
            Protocol::RayCp => pda(RAY_CP, &[b"vault_and_lp_mint_auth_seed"]).unwrap(),
            Protocol::RayAmm => pda(RAY_AMM, &[b"amm authority"]).unwrap(),
            _ => key(99),
        };
        fixture.accounts.insert(key(8), mint(0, Some(&authority)));
        let accounts = fixture.accounts.clone();
        let plan = fixture.plan.clone();
        let final_count = Arc::new(AtomicUsize::new(0));
        let counter = final_count.clone();
        Mock::given(method("POST")).respond_with(move|request:&Request| {
            let body:Value=request.body_json().unwrap();let params=&body["params"];
            let response=match body["method"].as_str().unwrap() {
                "getTokenAccountsByOwner"=>{
                    let has_receipt=protocol!=Protocol::Dlmm && accounts[&key(12)]["owner"]==params[1]["programId"];
                    json!({"context":{"slot":101},"value":if has_receipt {vec![json!({"pubkey":key(12)})]} else {vec![]}})
                }
                "getProgramAccounts"=>{
                    let correct=params[0]==protocol.program() && matches!(protocol,Protocol::RayCp|Protocol::RayAmm|Protocol::Dlmm);
                    let at=params[1]["minContextSlot"].as_u64().unwrap()+1;
                    json!({"context":{"slot":at},"value":if correct {vec![json!({"pubkey":plan.address,"account":accounts[&plan.address]})]}else{vec![]}})
                }
                "getMultipleAccounts"=>{
                    let keys=params[0].as_array().unwrap();
                    let final_read=keys.iter().any(|k|k==&key(1)) && keys.iter().any(|k|k==&wallet().address);
                    if final_read {counter.fetch_add(1,Ordering::SeqCst);assert!(keys.len()<=100);}
                    let at=if final_read {300}else{params[1]["minContextSlot"].as_u64().unwrap()+1};
                    json!({"context":{"slot":at},"value":keys.iter().map(|key|accounts.get(key.as_str().unwrap()).cloned().unwrap_or(Value::Null)).collect::<Vec<_>>()})
                }
                other=>panic!("Unexpected RPC {other}"),
            };
            ResponseTemplate::new(200).set_body_json(json!({"result":response}))
        }).mount(&server).await;
        let mut config = config(server.uri());
        config.liquidity = LiquidityConfig {
            enabled: true,
            kamino: false,
            pumpswap: protocol == Protocol::PumpSwap,
            orca: protocol == Protocol::Orca,
            meteora: matches!(protocol, Protocol::Dlmm | Protocol::Damm),
            raydium: matches!(
                protocol,
                Protocol::RayCp | Protocol::RayClmm | Protocol::RayAmm
            ),
        };
        let adapter = Solana::new(config, TokenFilter::default()).unwrap();
        let sources = adapter
            .wallets_and_liquidity(100, Some(&registry()))
            .await
            .unwrap_or_else(|e| panic!("{protocol:?}: {e:#}"));
        assert_eq!(
            sources
                .iter()
                .find(|s| s.source == protocol.label())
                .unwrap()
                .positions
                .len(),
            1,
            "{protocol:?}"
        );
        assert_eq!(final_count.load(Ordering::SeqCst), 1, "{protocol:?}");
        assert!(sources.iter().all(|s| s.state_cursor == Some(300)));
    }
}

#[tokio::test]
async fn discovery_balances_are_discarded_and_every_published_lp_account_comes_from_one_final_slot()
{
    let server = MockServer::start().await;
    let mut fixture = Fixture::constant(Protocol::PumpSwap);
    fixture.accounts.insert(key(8), mint(9, Some(&key(11))));
    let discovery = fixture.accounts.clone();
    let mut final_accounts = fixture.accounts.clone();
    final_accounts.insert(key(12), token(&key(8), &wallet().address, 200, 9));
    final_accounts.insert(key(14), token(&key(1), &key(11), 11000, 2));
    let count = Arc::new(AtomicUsize::new(0));
    let final_reads = count.clone();
    Mock::given(method("GET"))
        .and(path("/tokens/v2/tag"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id":key(1),"symbol":"A","isVerified":true},
            {"id":key(2),"symbol":"B","isVerified":true},
            {"id":key(8),"symbol":"RECEIPT","isVerified":true}
        ])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/price/v3"))
        .respond_with(|request: &Request| {
            let ids = request
                .url
                .query_pairs()
                .find(|(k, _)| k == "ids")
                .unwrap()
                .1;
            let requested: std::collections::BTreeSet<_> =
                ids.split(',').map(str::to_owned).collect();
            assert_eq!(
                requested,
                std::collections::BTreeSet::from([key(1), key(2)])
            );
            ResponseTemplate::new(200).set_body_json(
                json!({key(1):{"usdPrice":2,"blockId":300},key(2):{"usdPrice":3,"blockId":300}}),
            )
        })
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST")).respond_with(move|request:&Request| {
        let body:Value=request.body_json().unwrap();
        let response=match body["method"].as_str().unwrap() {
            "getTokenAccountsByOwner"=>json!({"context":{"slot":101},"value":if body["params"][1]["programId"]==TOKEN_PROGRAM { vec![json!({"pubkey":key(12)})] } else { vec![] }}),
            "getMultipleAccounts"=>{
                let keys=body["params"][0].as_array().unwrap();
                let final_read=keys.iter().any(|k|k==&key(14)) && keys.iter().any(|k|k==&key(12));
                let source=if final_read { final_reads.fetch_add(1,Ordering::SeqCst);assert!(keys.len()<=100);&final_accounts } else { &discovery };
                let values:Vec<_>=keys.iter().map(|k|source.get(k.as_str().unwrap()).cloned().unwrap_or(Value::Null)).collect();
                json!({"context":{"slot":if final_read { 300 } else { 110 }},"value":values})
            }
            "getSlot"=>json!(300),
            other=>panic!("Unexpected RPC method {other}"),
        };
        ResponseTemplate::new(200).set_body_json(json!({"result":response}))
    }).mount(&server).await;
    let mut config = config(server.uri());
    config.liquidity = LiquidityConfig {
        enabled: true,
        kamino: false,
        pumpswap: true,
        orca: false,
        meteora: false,
        raydium: false,
    };
    let mut adapter = Solana::new(config, TokenFilter::default()).unwrap();
    adapter.jupiter.api_url = server.uri();
    let sources: Vec<_> = adapter
        .read_sources(100)
        .await
        .into_iter()
        .map(|(_, s)| s.unwrap())
        .collect();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(sources.iter().all(|s| s.state_cursor == Some(300)));
    let lp = sources.iter().find(|s| s.source == "PumpSwap").unwrap();
    assert_eq!(lp.positions[0].components[0].amount, Decimal::from(22));
    assert_eq!(
        lp.positions[0].components[1].amount,
        "3.8".parse::<Decimal>().unwrap()
    );
    assert_eq!(
        lp.positions[0].net_usd.unwrap(),
        "55.4".parse::<Decimal>().unwrap()
    );
}
