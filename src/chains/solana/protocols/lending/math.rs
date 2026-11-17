//! Integer arithmetic follows the protocols' on-chain rounding. No f64 quantities.
use anyhow::{Context, Result, ensure};
use num_bigint::BigUint;

pub const YEAR: u64 = 31_536_000;
pub const EXCHANGE: u64 = 1_000_000_000_000;
pub fn big(n: impl Into<BigUint>) -> BigUint {
    n.into()
}
pub fn div(n: BigUint, d: BigUint) -> Result<BigUint> {
    ensure!(d != big(0u8), "Zero lending denominator");
    Ok(n / d)
}
pub fn ceil(n: BigUint, d: BigUint) -> Result<BigUint> {
    ensure!(d != big(0u8), "Zero lending denominator");
    Ok((n + &d - big(1u8)) / d)
}
pub fn sub(a: &BigUint, b: &BigUint) -> Result<BigUint> {
    ensure!(a >= b, "Lending amount/price underflow");
    Ok(a - b)
}
pub fn u64_value(n: BigUint) -> Result<u64> {
    n.try_into().context("Lending amount exceeds u64")
}
pub fn qmul(a: &BigUint, b: &BigUint) -> BigUint {
    (a * b) >> 48usize
}
pub fn qdiv(a: &BigUint, b: &BigUint) -> Result<BigUint> {
    div(a << 48usize, b.clone())
}
pub fn one() -> BigUint {
    big(1u8) << 48usize
}
pub fn q_amount(bits: BigUint, debt: bool) -> Result<u64> {
    u64_value(if debt {
        ceil(bits, one())?
    } else {
        bits >> 48usize
    })
}

/// Fluid/JupLend ticks encode debt/collateral ratios (1.0015^tick, Q48).
pub fn ratio_at_tick(tick: i32) -> Result<BigUint> {
    ensure!(
        (-16383..=16383).contains(&tick),
        "JupLend tick outside bounds"
    );
    let factors: [u128; 14] = [
        18419115400608638658,
        18391528108445969703,
        18336477419114433396,
        18226869890870665593,
        18009616477100071088,
        17582847377087825313,
        16759408633341240198,
        15226414841393184936,
        12568272644527235157,
        8563108841104354677,
        3975055583337633975,
        856577552520149366,
        39775317560084773,
        85764505686420,
    ];
    let mut factor = big(1u8) << 64usize;
    for (i, value) in factors.iter().enumerate() {
        if tick.unsigned_abs() & (1 << i) != 0 {
            factor = (factor * big(*value)) >> 64usize;
        }
    }
    if tick > 0 {
        factor = div(big(u128::MAX), factor)?;
        let round = factor.clone() & big(0xffffu32) != big(0u8);
        Ok((factor >> 16usize) + big(u8::from(round)))
    } else {
        Ok(factor >> 16usize)
    }
}

pub fn factor_multiply(a: u64, b: u64) -> Result<u64> {
    let product = big(a >> 15) * big(b >> 15);
    let shift = if product > (big(1u8) << 69usize) - big(1u8) {
        35
    } else {
        34
    };
    let exponent = (a & 0x7fff) + (b & 0x7fff) + shift as u64;
    ensure!(
        exponent >= 16384,
        "JupLend liquidation factor exponent underflow"
    );
    let exponent = exponent - 16384;
    if exponent > 0x7fff {
        return Ok((1u64 << 50) - 1);
    }
    u64_value(((product >> shift) << 15usize) | big(exponent))
}

pub fn factor_ratio(amount: BigUint, numerator: u64, denominator: u64) -> Result<BigUint> {
    ensure!(
        numerator > 0 && denominator > 0,
        "Missing JupLend liquidation factor"
    );
    let a = numerator & 0x7fff;
    let b = denominator & 0x7fff;
    ensure!(b >= a, "Invalid JupLend liquidation factor order");
    if b - a >= 129 {
        return Ok(big(0u8));
    }
    div(
        amount * big(numerator >> 15),
        big(denominator >> 15) << (b - a) as usize,
    )
}
