use anyhow::{Context, Result, ensure};
use num_bigint::BigUint;

pub fn share(amount: u64, liquidity: u128, supply: u128) -> Result<u64> {
    if liquidity == 0 {
        return Ok(0);
    }
    ensure!(supply > 0 && liquidity <= supply, "Invalid LP share/supply");
    (BigUint::from(amount) * BigUint::from(liquidity) / BigUint::from(supply))
        .try_into()
        .context("LP quantity exceeds u64")
}

/// Both CLMM protocols use Q64 sqrt prices. DAMM additionally scales L by 2^64.
pub fn concentrated(
    liquidity: u128,
    sqrt: u128,
    lower: u128,
    upper: u128,
    scaled_liquidity: bool,
) -> Result<[u64; 2]> {
    ensure!(
        lower > 0 && upper > lower && sqrt > 0,
        "Invalid LP price range"
    );
    let price = sqrt.clamp(lower, upper);
    let mut a = BigUint::from(liquidity) * BigUint::from(upper - price);
    let mut b = BigUint::from(liquidity) * BigUint::from(price - lower);
    if !scaled_liquidity {
        a <<= 64;
        b >>= 64;
    } else {
        b >>= 128;
    }
    a /= BigUint::from(price) * BigUint::from(upper);
    Ok([
        a.try_into().context("LP token A overflow")?,
        b.try_into().context("LP token B overflow")?,
    ])
}

pub fn growth_fee(liquidity: u128, growth_delta: u128, shift: usize, pending: u64) -> Result<u64> {
    let earned: u64 = ((BigUint::from(liquidity) * BigUint::from(growth_delta)) >> shift)
        .try_into()
        .context("LP fee overflow")?;
    pending.checked_add(earned).context("LP fee overflow")
}

pub fn inside_growth(
    global: u128,
    outside_lower: u128,
    outside_upper: u128,
    current: i32,
    lower: i32,
    upper: i32,
) -> u128 {
    let below = if current >= lower {
        outside_lower
    } else {
        global.wrapping_sub(outside_lower)
    };
    let above = if current < upper {
        outside_upper
    } else {
        global.wrapping_sub(outside_upper)
    };
    global.wrapping_sub(below).wrapping_sub(above)
}

/// Raydium's integer tick constants differ from Orca's rounding; use its own factors.
/// Factors: raydium-io/raydium-clmm, libraries/tick_math.rs (Apache-2.0).
pub fn ray_sqrt(tick: i32) -> Result<u128> {
    ensure!(
        (-443636..=443636).contains(&tick),
        "Raydium tick out of bounds"
    );
    let factors: [u128; 19] = [
        0xfffcb933bd6fb800,
        0xfff97272373d4000,
        0xfff2e50f5f657000,
        0xffe5caca7e10f000,
        0xffcb9843d60f7000,
        0xff973b41fa98e800,
        0xff2ea16466c9b000,
        0xfe5dee046a9a3800,
        0xfcbe86c7900bb000,
        0xf987a7253ac65800,
        0xf3392b0822bb6000,
        0xe7159475a2caf000,
        0xd097f3bdfd2f2000,
        0xa9f746462d9f8000,
        0x70d869a156f31c00,
        0x31be135f97ed3200,
        0x9aa508b5b85a500,
        0x5d6af8dedc582c,
        0x2216e584f5fa,
    ];
    let mut ratio = 1u128 << 64;
    for (i, factor) in factors.iter().enumerate() {
        if tick.unsigned_abs() & (1 << i) != 0 {
            ratio = (ratio * factor) >> 64;
        }
    }
    Ok(if tick > 0 { u128::MAX / ratio } else { ratio })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clmm_principal_matches_official_orca_quotes_below_inside_and_above_range() {
        for liquidity in [0, 1, 1000, 1_000_000_000_000u128] {
            for tick in [-200, -100, 0, 100, 200] {
                let sqrt = orca_whirlpools_core::tick_index_to_sqrt_price(tick);
                let expected = orca_whirlpools_core::decrease_liquidity_quote(
                    liquidity, 0, sqrt, -100, 100, None, None,
                )
                .unwrap();
                assert_eq!(
                    concentrated(
                        liquidity,
                        sqrt,
                        orca_whirlpools_core::tick_index_to_sqrt_price(-100),
                        orca_whirlpools_core::tick_index_to_sqrt_price(100),
                        false
                    )
                    .unwrap(),
                    [expected.token_est_a, expected.token_est_b]
                );
            }
        }
        assert_eq!(ray_sqrt(-443636).unwrap(), 4_295_048_016);
        assert_eq!(
            ray_sqrt(443636).unwrap(),
            79_226_673_521_066_979_257_578_248_091
        );
        assert!(ray_sqrt(443637).is_err());
    }
    #[test]
    fn fee_growth_wraps_at_u128_and_invalid_supply_is_rejected() {
        assert_eq!(inside_growth(5, 2, 1, 0, -10, 10), 2);
        assert_eq!(
            growth_fee(2, 5u128.wrapping_sub(u128::MAX - 4), 0, 3).unwrap(),
            23
        );
        assert!(share(100, 1, 0).is_err());
        assert!(share(100, 11, 10).is_err());
        assert_eq!(share(u64::MAX, u128::MAX, u128::MAX).unwrap(), u64::MAX);
    }
}
