//! Save's deployed mainnet packed layouts and WAD interest arithmetic.
use crate::chains::solana::protocols::{
    lending::math::*,
    lp::{Accounts, accounts::Bytes, required},
};
use anyhow::{Result, ensure};
use num_bigint::BigUint;

pub const PROGRAM: &str = "So1endDq2YkqhipRh3WViPa8hdiSpxWy6z3Z6tMCpAo";
pub const WAD: u64 = 1_000_000_000_000_000_000;
const SLOTS_PER_YEAR: u64 = 63_072_000;
fn wad() -> BigUint {
    big(WAD)
}
fn mul(a: &BigUint, b: &BigUint) -> BigUint {
    a * b / wad()
}
fn ratio(a: BigUint, b: BigUint) -> Result<BigUint> {
    div(a * wad(), b)
}

pub fn bytes(accounts: &Accounts, address: &str, length: usize) -> Result<Bytes> {
    let b = Bytes::account(required(accounts, address)?, PROGRAM, None)?;
    ensure!(
        b.0.len() == length && b.u8(0)? == 1,
        "Invalid Save account size/version"
    );
    Ok(b)
}
pub struct Obligation {
    pub owner: String,
    pub market: String,
    pub deposits: Vec<(String, u64)>,
    /// Reserve, cumulative borrow rate, borrowed WAD units.
    pub borrows: Vec<(String, u128, u128)>,
}
impl Obligation {
    pub fn read(accounts: &Accounts, address: &str) -> Result<Self> {
        let b = bytes(accounts, address, 1300)?;
        let deposits = b.u8(202)? as usize;
        let borrows = b.u8(203)? as usize;
        ensure!(
            deposits + borrows <= 10 && deposits * 88 + borrows * 112 <= 1096,
            "Invalid Save obligation entry count"
        );
        let mut seen = std::collections::BTreeSet::new();
        let mut supplied = Vec::new();
        let mut borrowed = Vec::new();
        let mut at = 204;
        for _ in 0..deposits {
            let reserve = b.key(at)?;
            ensure!(
                seen.insert(reserve.clone()),
                "Duplicate Save collateral reserve"
            );
            supplied.push((reserve, b.u64(at + 32)?));
            at += 88;
        }
        seen.clear();
        for _ in 0..borrows {
            let reserve = b.key(at)?;
            ensure!(
                seen.insert(reserve.clone()),
                "Duplicate Save borrow reserve"
            );
            borrowed.push((reserve, b.u128(at + 32)?, b.u128(at + 48)?));
            at += 112;
        }
        Ok(Self {
            owner: b.key(42)?,
            market: b.key(10)?,
            deposits: supplied,
            borrows: borrowed,
        })
    }
}
pub struct Reserve {
    pub mint: String,
    pub receipt: String,
    pub market: String,
    pub decimals: u8,
    pub supply: u64,
    pub total: BigUint,
    pub borrow_index: BigUint,
}
impl Reserve {
    pub fn read(accounts: &Accounts, address: &str, slot: u64) -> Result<Self> {
        let b = bytes(accounts, address, 619)?;
        ensure!(b.u64(1)? <= slot, "Save reserve update ahead of snapshot");
        let available = big(b.u64(171)?) * wad();
        let borrowed = big(b.u128(179)?);
        let mut fees = big(b.u128(373)?);
        let utilization = if borrowed == big(0u8) {
            big(0u8)
        } else {
            ratio(borrowed.clone(), &available + &borrowed)?
        };
        let percent = |n: u64| big(n) * wad() / big(100u8);
        let optimal = percent(b.u8(299)? as u64);
        let maximum = percent(b.u8(470)?.max(b.u8(299)?) as u64);
        let min_rate = percent(b.u8(303)? as u64);
        let optimal_rate = percent(b.u8(304)? as u64);
        let maximum_rate = percent(b.u8(305)? as u64);
        let super_rate = percent(b.u64(471)?.max(b.u8(305)? as u64));
        ensure!(
            optimal <= maximum && maximum <= wad() && b.u8(372)? <= 100,
            "Invalid Save interest configuration"
        );
        let interpolate = |x: &BigUint,
                           a: &BigUint,
                           z: &BigUint,
                           lo: &BigUint,
                           hi: &BigUint|
         -> Result<BigUint> {
            Ok(lo + mul(&ratio(sub(x, a)?, sub(z, a)?)?, &sub(hi, lo)?))
        };
        let rate = if utilization <= optimal {
            if optimal == big(0u8) {
                min_rate
            } else {
                interpolate(&utilization, &big(0u8), &optimal, &min_rate, &optimal_rate)?
            }
        } else if utilization <= maximum {
            interpolate(
                &utilization,
                &optimal,
                &maximum,
                &optimal_rate,
                &maximum_rate,
            )?
        } else {
            interpolate(&utilization, &maximum, &wad(), &maximum_rate, &super_rate)?
        };
        let mut base = wad() + rate / big(SLOTS_PER_YEAR);
        let mut exponent = slot - b.u64(1)?;
        let mut growth = wad();
        while exponent > 0 {
            if exponent & 1 != 0 {
                growth = mul(&growth, &base);
            }
            exponent >>= 1;
            if exponent > 0 {
                base = mul(&base, &base);
            }
            ensure!(
                growth.bits() <= 128 && base.bits() <= 128,
                "Save interest projection overflow"
            );
        }
        let projected_borrow = mul(&borrowed, &growth);
        fees += mul(
            &sub(&projected_borrow, &borrowed)?,
            &percent(b.u8(372)? as u64),
        );
        let total = sub(&(available + projected_borrow), &fees)?;
        Ok(Self {
            mint: b.key(42)?,
            receipt: b.key(227)?,
            market: b.key(10)?,
            decimals: b.u8(74)?,
            supply: b.u64(259)?,
            total,
            borrow_index: mul(&big(b.u128(195)?), &growth),
        })
    }
    pub fn collateral(&self, shares: u64) -> Result<u64> {
        if shares == 0 {
            return Ok(0);
        }
        // Save first truncates the collateral-per-liquidity rate to a WAD,
        // then divides by that rate. Keep that order to match redemption.
        let exchange = if self.supply == 0 || self.total == big(0u8) {
            wad()
        } else {
            div(big(self.supply) * wad() * wad(), self.total.clone())?
        };
        u64_value(div(big(shares) * wad(), exchange)?)
    }
    pub fn debt(&self, prior_index: u128, amount: u128) -> Result<u64> {
        if amount == 0 {
            return Ok(0);
        }
        ensure!(
            self.borrow_index >= big(prior_index),
            "Save obligation borrow index exceeds reserve"
        );
        // Preserve fractional WAD debt until the final native-unit rounding up.
        let compounded_rate = ratio(self.borrow_index.clone(), big(prior_index))?;
        u64_value(ceil(mul(&big(amount), &compounded_rate), wad())?)
    }
}
