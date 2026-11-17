//! Intrinsic valuations from the final account reads. The address directory is discovery metadata,
//! never a trust list or a source of balances/prices.
use crate::{
    chains::solana::{
        SOL_MINT, TOKEN_2022_PROGRAM, TOKEN_PROGRAM,
        jupiter::{Price, Prices},
        protocols::{
            lending::{CLOCK, clock_time},
            lp::{
                Accounts,
                accounts::{Bytes, key_bytes, pda},
                raw_amount, required, token_info,
            },
        },
    },
    model::SourceSnapshot,
};
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

pub const INF: &str = "5oVNBeEEQvYi1cX3ir8Dx5n1P7pdxydbGF2X4TxVusJm";
const INF_PROGRAM: &str = "5ocnV1qiCgaQR8Jb8xWnVbApfaygJ8tNoZfgPwsgx9kx";
#[derive(Clone, Deserialize)]
struct Pool {
    pool: String,
    program: String,
}
static POOLS: LazyLock<BTreeMap<String, Pool>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../data/stake-pools.json"))
        .expect("bundled stake pool directory")
});

#[derive(Default)]
pub struct OnchainRead {
    pub sources: Vec<SourceSnapshot>,
    pub rates: Vec<NavRate>,
    pub errors: BTreeMap<String, String>,
}
impl From<Vec<SourceSnapshot>> for OnchainRead {
    fn from(sources: Vec<SourceSnapshot>) -> Self {
        Self {
            sources,
            ..Self::default()
        }
    }
}
#[derive(Clone, Debug)]
pub struct NavRate {
    pub mint: String,
    pub ratio: Decimal,
    pub slot: u64,
    pub description: String,
}
#[derive(Clone)]
pub(crate) struct Plan {
    mint: String,
    pool: String,
    program: String,
}

pub(crate) fn plans(
    keys: &BTreeSet<String>,
    accounts: &Accounts,
    wallets: &BTreeSet<&str>,
) -> Result<Vec<Plan>> {
    let mut candidates = keys.clone();
    for account in accounts.values() {
        if let Some(info) = token_info(account)
            && info["owner"].as_str().is_some_and(|w| wallets.contains(w))
            && raw_amount(info)? > 0
            && let Some(mint) = info["mint"].as_str()
        {
            candidates.insert(mint.into());
        }
    }
    candidates
        .into_iter()
        .filter_map(|mint| {
            if mint == INF {
                Some(pda(INF_PROGRAM, &[b"state"]).map(|pool| Plan {
                    mint,
                    pool,
                    program: INF_PROGRAM.into(),
                }))
            } else {
                POOLS.get(&mint).map(|pool| {
                    Ok(Plan {
                        mint,
                        pool: pool.pool.clone(),
                        program: pool.program.clone(),
                    })
                })
            }
        })
        .collect()
}
pub(crate) fn dependencies(plans: &[Plan]) -> BTreeSet<String> {
    plans
        .iter()
        .flat_map(|p| [p.mint.clone(), p.pool.clone(), CLOCK.into()])
        .collect()
}
pub(crate) fn read(
    plans: &[Plan],
    accounts: &Accounts,
    slots: super::snapshot::Slots,
) -> (Vec<NavRate>, BTreeMap<String, String>) {
    let mut rates = Vec::new();
    let mut errors = BTreeMap::new();
    for plan in plans {
        match rate(plan, accounts, slots) {
            Ok(rate) => rates.push(rate),
            Err(error) => {
                errors.insert(
                    plan.mint.clone(),
                    format!("On-chain NAV unavailable: {error:#}"),
                );
            }
        }
    }
    (rates, errors)
}
fn rate(
    plan: &Plan,
    accounts: &Accounts,
    slots: impl Into<super::snapshot::Slots>,
) -> Result<NavRate> {
    let slots = slots.into();
    let slot = slots.last;
    clock_time(accounts, slots)?;
    let mint = required(accounts, &plan.mint)?;
    let info = &mint["data"]["parsed"]["info"];
    ensure!(
        [TOKEN_PROGRAM, TOKEN_2022_PROGRAM].contains(&mint["owner"].as_str().unwrap_or(""))
            && mint["data"]["parsed"]["type"].as_str() == Some("mint")
            && info["decimals"].as_u64() == Some(9)
            && info["isInitialized"].as_bool() == Some(true),
        "Invalid staking mint"
    );
    let b = Bytes::account(required(accounts, &plan.pool)?, &plan.program, None)?;
    let (backing, supply, label) = if plan.mint == INF {
        ensure!(
            b.0.len() == 240 && b.u8(12)? == 2,
            "Unsupported Infinity version"
        );
        ensure!(
            b.u8(13)? == 0 && b.u8(14)? == 0,
            "Infinity disabled or rebalancing"
        );
        ensure!(
            b.key(144)? == plan.mint && info["mintAuthority"].as_str() == Some(plan.pool.as_str()),
            "Infinity mint/authority mismatch"
        );
        let supply = info["supply"]
            .as_str()
            .context("Infinity supply missing")?
            .parse::<u64>()?;
        (
            infinity_backing(&b, slot)?,
            supply,
            "Infinity redemption NAV (before redemption fees)",
        )
    } else {
        ensure!(
            b.u8(0)? == 1
                && b.key(162)? == plan.mint
                && b.key(226)? == mint["owner"].as_str().unwrap_or(""),
            "Stake pool mint/program mismatch"
        );
        let authority = pda(&plan.program, &[&key_bytes(&plan.pool)?, b"withdraw"])?;
        ensure!(
            info["mintAuthority"].as_str() == Some(authority.as_str()),
            "Stake pool mint authority mismatch"
        );
        let clock = required(accounts, CLOCK)?;
        let epoch = if let Some(epoch) = clock["data"]["parsed"]["info"]["epoch"].as_u64() {
            epoch
        } else {
            Bytes::account(clock, "Sysvar1111111111111111111111111111111111111", None)?.u64(16)?
        };
        ensure!(
            b.u64(274)? == epoch,
            "Stake pool has not updated for snapshot epoch {epoch}"
        );
        (
            b.u64(258)?,
            b.u64(266)?,
            "Stake pool redemption NAV (before redemption fees)",
        )
    };
    ensure!(backing > 0 && supply > 0, "Empty staking pool");
    let ratio = Decimal::from(backing)
        .checked_div(Decimal::from(supply))
        .context("NAV ratio overflow")?;
    Ok(NavRate {
        mint: plan.mint.clone(),
        ratio,
        slot,
        description: format!(
            "{label} · {ratio} SOL/token · state {} · pool {}",
            slots.description(),
            plan.pool
        ),
    })
}

// Infinity V2 ReleaseYield::calc: Q63 exponentiation, ceil withheld and ceil fees.
fn infinity_backing(b: &Bytes, slot: u64) -> Result<u64> {
    let elapsed = slot
        .checked_sub(b.u64(232)?)
        .context("Infinity release slot is in the future")?;
    let q = 1u128 << 63;
    let rps = u128::from(b.u64(208)?);
    let fee = u128::from(b.u32(8)?);
    ensure!(
        (9_223_372..=q).contains(&rps) && fee <= 1_000_000_000,
        "Invalid Infinity yield parameters"
    );
    let mut power = q - rps;
    let mut factor = q;
    let mut n = elapsed;
    while n > 0 {
        if n & 1 != 0 {
            factor = factor * power / q;
        }
        power = power * power / q;
        n >>= 1;
    }
    let withheld = u128::from(b.u64(216)?);
    let remaining = (withheld * factor).div_ceil(q);
    let fees = u128::from(b.u64(224)?) + ((withheld - remaining) * fee).div_ceil(1_000_000_000);
    u128::from(b.u64(0)?)
        .checked_sub(remaining + fees)
        .context("Infinity backing underflow")?
        .try_into()
        .context("Infinity backing overflow")
}

pub fn apply(rates: &[NavRate], prices: &mut Prices, current_slot: u64, max_age: u64) {
    let Some(base) = prices
        .get(SOL_MINT)
        .filter(|p| p.fresh(current_slot, max_age))
        .cloned()
    else {
        return;
    };
    for rate in rates {
        // Validate each constituent, not just their minimum slot: a future
        // state slot must not be hidden by an older, otherwise fresh SOL quote.
        if !(Price {
            usd: rate.ratio,
            block_id: rate.slot,
            provenance: None,
        })
        .fresh(current_slot, max_age)
        {
            continue;
        }
        if prices
            .get(&rate.mint)
            .is_some_and(|p| p.fresh(current_slot, max_age))
        {
            continue;
        }
        let Some(usd) = rate.ratio.checked_mul(base.usd) else {
            continue;
        };
        let price = Price {
            usd,
            block_id: rate.slot.min(base.block_id),
            provenance: Some(format!(
                "{} · Jupiter SOL ${} at slot {}",
                rate.description,
                base.usd.normalize(),
                base.block_id
            )),
        };
        if price.fresh(current_slot, max_age) {
            prices.insert(rate.mint.clone(), price);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde_json::{Value, json};
    const BULK: &str = "BULKoNSGzxtCqzwTvg5hFJg8fx6dqZRScyXe5LYMfxrn";
    fn account(program: &str, b: &[u8]) -> Value {
        json!({"owner":program,"data":[STANDARD.encode(b),"base64"]})
    }
    fn put(b: &mut [u8], at: usize, value: u64) {
        b[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    fn fixture() -> (Plan, Accounts) {
        let pool = &POOLS[BULK];
        let plan = Plan {
            mint: BULK.into(),
            pool: pool.pool.clone(),
            program: pool.program.clone(),
        };
        let mut b = vec![0; 282];
        b[0] = 1;
        b[162..194].copy_from_slice(&key_bytes(BULK).unwrap());
        b[226..258].copy_from_slice(&key_bytes(TOKEN_PROGRAM).unwrap());
        put(&mut b, 258, 150_000_000_000);
        put(&mut b, 266, 100_000_000_000);
        put(&mut b, 274, 10);
        let authority = pda(
            &plan.program,
            &[&key_bytes(&plan.pool).unwrap(), b"withdraw"],
        )
        .unwrap();
        let mint = json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"mint","info":{"decimals":9,"isInitialized":true,"supply":"99000000000","mintAuthority":authority}}}});
        let clock = json!({"owner":"Sysvar1111111111111111111111111111111111111","data":{"parsed":{"info":{"slot":300,"unixTimestamp":1800000000,"epoch":10}}}});
        let accounts = BTreeMap::from([
            (plan.pool.clone(), account(&plan.program, &b)),
            (BULK.into(), mint),
            (CLOCK.into(), clock),
        ]);
        (plan, accounts)
    }
    #[test]
    fn pool_uses_published_supply_and_checks_owner_authority_epoch_and_clock() {
        let (plan, accounts) = fixture();
        assert_eq!(
            rate(&plan, &accounts, 300).unwrap().ratio,
            Decimal::new(15, 1)
        );
        for case in 0..5 {
            let mut invalid = accounts.clone();
            match case {
                0 => invalid.get_mut(&plan.pool).unwrap()["owner"] = json!(TOKEN_PROGRAM),
                1 => {
                    invalid.get_mut(BULK).unwrap()["data"]["parsed"]["info"]["mintAuthority"] =
                        json!(TOKEN_PROGRAM)
                }
                2 => invalid.get_mut(CLOCK).unwrap()["data"]["parsed"]["info"]["epoch"] = json!(11),
                3 => invalid.get_mut(CLOCK).unwrap()["data"]["parsed"]["info"]["slot"] = json!(299),
                _ => {
                    invalid.remove(&plan.pool);
                }
            }
            let (rates, errors) = read(std::slice::from_ref(&plan), &invalid, 300.into());
            assert!(rates.is_empty(), "case {case}");
            assert!(errors.contains_key(BULK));
        }
    }
    #[test]
    fn nav_requires_fresh_base_and_state_and_prefers_fresh_market_quote() {
        let (plan, accounts) = fixture();
        let rate = rate(&plan, &accounts, 300).unwrap();
        let quote = |usd, slot| Price {
            usd: Decimal::from(usd),
            block_id: slot,
            provenance: None,
        };
        let mut prices = BTreeMap::from([
            (SOL_MINT.into(), quote(100, 299)),
            (BULK.into(), quote(999, 1)),
        ]);
        apply(std::slice::from_ref(&rate), &mut prices, 300, 20);
        assert_eq!(prices[BULK].usd, Decimal::from(150));
        assert_eq!(prices[BULK].block_id, 299);
        assert!(
            prices[BULK]
                .provenance
                .as_ref()
                .unwrap()
                .contains("state slot 300")
        );
        prices.insert(BULK.into(), quote(145, 299));
        apply(std::slice::from_ref(&rate), &mut prices, 300, 20);
        assert_eq!(prices[BULK].usd, Decimal::from(145));
        prices.remove(BULK);
        prices.insert(SOL_MINT.into(), quote(100, 1));
        apply(std::slice::from_ref(&rate), &mut prices, 300, 20);
        assert!(!prices.contains_key(BULK));
        prices.insert(SOL_MINT.into(), quote(100, 400));
        apply(std::slice::from_ref(&rate), &mut prices, 400, 20);
        assert!(!prices.contains_key(BULK));
        let future = NavRate { slot: 1000, ..rate };
        apply(&[future], &mut prices, 400, 20);
        assert!(!prices.contains_key(BULK));
    }
    #[test]
    fn infinity_excludes_unreleased_yield_and_protocol_fees_matches_official_sdk() {
        for (rps, slot, remaining, fees) in [
            (9_223_372_036_854, 110, 99_999_000_005u64, 10_100_000u64),
            (9_223_372_036_854, 1_000_000, 36_791_604_702, 6_330_839_530),
            (9_223_372_036, 110, 99_999_999_001, 10_000_100),
            (9_223_372_036, 1_000_000, 99_900_059_974, 19_994_003),
        ] {
            let mut b = Bytes(vec![0; 240]);
            put(&mut b.0, 0, 1_000_000_000_000);
            b.0[8..12].copy_from_slice(&100_000_000u32.to_le_bytes());
            put(&mut b.0, 208, rps);
            put(&mut b.0, 216, 100_000_000_000);
            put(&mut b.0, 224, 10_000_000);
            put(&mut b.0, 232, 100);
            assert_eq!(
                infinity_backing(&b, slot).unwrap(),
                1_000_000_000_000 - remaining - fees
            );
            assert!(infinity_backing(&b, 99).is_err());
        }
    }
    #[test]
    fn infinity_checks_mint_version_and_readiness() {
        let (_, mut accounts) = fixture();
        let pool = pda(INF_PROGRAM, &[b"state"]).unwrap();
        let plan = Plan {
            mint: INF.into(),
            pool: pool.clone(),
            program: INF_PROGRAM.into(),
        };
        let mut b = vec![0; 240];
        put(&mut b, 0, 200_000_000_000);
        b[12] = 2;
        b[144..176].copy_from_slice(&key_bytes(INF).unwrap());
        put(&mut b, 208, 39_328_803_111_936);
        put(&mut b, 232, 300);
        let mut mint = accounts.remove(BULK).unwrap();
        mint["data"]["parsed"]["info"]["mintAuthority"] = json!(pool);
        mint["data"]["parsed"]["info"]["supply"] = json!("100000000000");
        accounts.insert(INF.into(), mint);
        accounts.insert(pool.clone(), account(INF_PROGRAM, &b));
        assert_eq!(rate(&plan, &accounts, 300).unwrap().ratio, Decimal::from(2));
        for at in [12, 13, 14] {
            let mut invalid = b.clone();
            invalid[at] = 1;
            accounts.insert(pool.clone(), account(INF_PROGRAM, &invalid));
            assert!(rate(&plan, &accounts, 300).is_err());
        }
    }
    #[test]
    fn catalog_is_address_metadata_and_includes_project0_collateral() {
        for mint in [
            BULK,
            "Comp4ssDzXcLeu2MnLuGNNFC4cmLPMng8qWHPvzAMU1h",
            "picobAEvs6w7QEknPce34wAE4gknZA9v5tTonnmHYdX",
            "Bybit2vBJGhPF52GBdNaQfUJ6ZpThSgHBobjWZpLPb4B",
        ] {
            assert!(POOLS.contains_key(mint));
            assert!(
                !crate::chains::solana::jupiter::trust(mint, None, &Default::default()).accepted()
            );
        }
        for (mint, pool) in POOLS.iter() {
            key_bytes(mint).unwrap();
            key_bytes(&pool.pool).unwrap();
            key_bytes(&pool.program).unwrap();
        }
    }
}
