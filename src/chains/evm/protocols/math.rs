//! Integer Q96 liquidity math. Tick factors and rounding follow Uniswap's
//! GPL-2.0-or-later TickMath; quantities are rounded down to raw token units.
use alloy_primitives::U256;
use anyhow::{Context, Result, ensure};
use num_bigint::BigUint;

fn big(value: U256) -> BigUint {
    BigUint::from_bytes_be(&value.to_be_bytes::<32>())
}
fn uint(value: BigUint) -> Result<U256> {
    let bytes = value.to_bytes_be();
    ensure!(bytes.len() <= 32, "EVM LP quantity overflow");
    Ok(U256::from_be_slice(&bytes))
}

pub fn mul_div(amount: U256, numerator: U256, denominator: U256, round_up: bool) -> Result<U256> {
    ensure!(denominator != U256::ZERO, "Zero protocol share denominator");
    let product = big(amount) * big(numerator);
    let denominator = big(denominator);
    uint(if round_up {
        (product + &denominator - BigUint::from(1_u8)) / denominator
    } else {
        product / denominator
    })
}

pub fn v2_amounts(
    held: U256,
    supply: U256,
    balances: [U256; 2],
    reserves: [U256; 2],
    k_last: U256,
    fee_on: bool,
) -> Result<[U256; 2]> {
    ensure!(
        supply != U256::ZERO && held <= supply,
        "Invalid Uniswap v2 share supply"
    );
    let mut effective = big(supply);
    if fee_on && k_last != U256::ZERO {
        let root_k = (big(reserves[0]) * big(reserves[1])).sqrt();
        let last = big(k_last).sqrt();
        if root_k > last {
            effective += big(supply) * (&root_k - &last) / (&root_k * BigUint::from(5_u8) + last);
        }
    }
    Ok([
        uint(big(held) * big(balances[0]) / &effective)?,
        uint(big(held) * big(balances[1]) / effective)?,
    ])
}

pub fn sqrt_price_at_tick(tick: i32) -> Result<U256> {
    ensure!(
        (-887272..=887272).contains(&tick),
        "Uniswap tick outside supported range"
    );
    let factors = [
        "fffcb933bd6fad37aa2d162d1a594001",
        "fff97272373d413259a46990580e213a",
        "fff2e50f5f656932ef12357cf3c7fdcc",
        "ffe5caca7e10e4e61c3624eaa0941cd0",
        "ffcb9843d60f6159c9db58835c926644",
        "ff973b41fa98c081472e6896dfb254c0",
        "ff2ea16466c96a3843ec78b326b52861",
        "fe5dee046a99a2a811c461f1969c3053",
        "fcbe86c7900a88aedcffc83b479aa3a4",
        "f987a7253ac413176f2b074cf7815e54",
        "f3392b0822b70005940c7a398e4b70f3",
        "e7159475a2c29b7443b29c7fa6e889d9",
        "d097f3bdfd2022b8845ad8f792aa5825",
        "a9f746462d870fdf8a65dc1f90e061e5",
        "70d869a156d2a1b890bb3df62baf32f7",
        "31be135f97d08fd981231505542fcfa6",
        "9aa508b5b7a84e1c677de54f3e99bc9",
        "5d6af8dedb81196699c329225ee604",
        "2216e584f5fa1ea926041bedfe98",
        "48a170391f7dc42444e8fa2",
    ];
    let mut ratio = BigUint::from(1_u8) << 128;
    for (bit, factor) in factors.iter().enumerate() {
        if tick.unsigned_abs() & (1 << bit) != 0 {
            ratio = (ratio
                * BigUint::parse_bytes(factor.as_bytes(), 16).context("Invalid tick factor")?)
                >> 128;
        }
    }
    if tick > 0 {
        ratio = big(U256::MAX) / ratio;
    }
    let remainder = &ratio % (BigUint::from(1_u8) << 32);
    uint((ratio >> 32) + BigUint::from(u8::from(remainder != BigUint::default())))
}

pub fn principal(liquidity: u128, sqrt_price: U256, lower: i32, upper: i32) -> Result<[U256; 2]> {
    ensure!(lower < upper, "Invalid Uniswap position range");
    let a = big(sqrt_price_at_tick(lower)?);
    let b = big(sqrt_price_at_tick(upper)?);
    let p = big(sqrt_price);
    ensure!(p > BigUint::default(), "Uniswap pool has no price");
    let q = BigUint::from(1_u8) << 96;
    let l = BigUint::from(liquidity);
    let (amount0, amount1) = if p <= a {
        ((&l * &q * (&b - &a) / &b) / &a, BigUint::default())
    } else if p < b {
        ((&l * &q * (&b - &p) / &b) / &p, &l * (&p - &a) / &q)
    } else {
        (BigUint::default(), &l * (&b - &a) / &q)
    };
    Ok([uint(amount0)?, uint(amount1)?])
}

pub struct FeeGrowth {
    pub global: U256,
    pub outside_lower: U256,
    pub outside_upper: U256,
    pub last: U256,
    pub owed: u128,
}

/// V4 keeps fee amounts as uint256; v3's uint128 owed-token wrap does not apply.
pub fn v4_fees(liquidity: u128, inside: U256, last: U256) -> Result<U256> {
    uint((big(inside.wrapping_sub(last)) * BigUint::from(liquidity)) >> 128)
}

pub fn fees(liquidity: u128, tick: i32, lower: i32, upper: i32, growth: FeeGrowth) -> Result<U256> {
    let FeeGrowth {
        global,
        outside_lower,
        outside_upper,
        last,
        owed,
    } = growth;
    let below = if tick >= lower {
        outside_lower
    } else {
        global.wrapping_sub(outside_lower)
    };
    let above = if tick < upper {
        outside_upper
    } else {
        global.wrapping_sub(outside_upper)
    };
    let inside = global.wrapping_sub(below).wrapping_sub(above);
    let accrued = (big(inside.wrapping_sub(last)) * BigUint::from(liquidity)) >> 128;
    // Position accounting narrows accrued fees to uint128 and wraps owed fees.
    let mask = (BigUint::from(1_u8) << 128) - BigUint::from(1_u8);
    uint((accrued + BigUint::from(owed)) & mask)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn v4_fee_growth_wraps_but_fee_amounts_keep_all_256_bits() {
        let liquidity = 1_u128 << 127;
        let q128 = U256::from(1) << 128;
        assert_eq!(
            v4_fees(liquidity, q128 * U256::from(3), U256::ZERO).unwrap(),
            U256::from(3) << 127
        );
        assert_eq!(
            v4_fees(liquidity, q128, U256::ZERO.wrapping_sub(q128)).unwrap(),
            q128
        );
    }

    #[test]
    fn q96_ticks_and_liquidity_match_uniswap_rounding_below_inside_and_above_range() {
        assert_eq!(sqrt_price_at_tick(0).unwrap(), U256::from(1) << 96);
        assert_eq!(
            sqrt_price_at_tick(-887272).unwrap(),
            U256::from(4295128739_u64)
        );
        assert_eq!(
            sqrt_price_at_tick(887272).unwrap(),
            U256::from_str("1461446703485210103287273052203988822378723970342").unwrap()
        );
        for (tick, amounts) in [(-120, [5999_u64, 0]), (0, [2995, 2995]), (120, [0, 5999])] {
            assert_eq!(
                principal(1_000_000, sqrt_price_at_tick(tick).unwrap(), -60, 60).unwrap(),
                amounts.map(U256::from)
            );
        }
        assert!(sqrt_price_at_tick(887273).is_err());
        assert!(principal(1, U256::ZERO, -60, 60).is_err());
    }

    #[test]
    fn accrued_fees_include_owed_tokens_and_match_uint256_and_uint128_wrapping() {
        let q = U256::from(1) << 128;
        assert_eq!(
            fees(
                1_000_000,
                0,
                -60,
                60,
                FeeGrowth {
                    global: q * U256::from(10),
                    outside_lower: q * U256::from(2),
                    outside_upper: q * U256::from(3),
                    last: q * U256::from(4),
                    owed: 7
                }
            )
            .unwrap(),
            U256::from(1_000_007)
        );
        assert_eq!(
            fees(
                2,
                0,
                -60,
                60,
                FeeGrowth {
                    global: q,
                    outside_lower: U256::ZERO,
                    outside_upper: U256::ZERO,
                    last: U256::ZERO.wrapping_sub(q),
                    owed: 3
                }
            )
            .unwrap(),
            U256::from(7)
        );
        assert_eq!(
            fees(
                1,
                0,
                -60,
                60,
                FeeGrowth {
                    global: q,
                    outside_lower: U256::ZERO,
                    outside_upper: U256::ZERO,
                    last: U256::ZERO,
                    owed: u128::MAX
                }
            )
            .unwrap(),
            U256::ZERO
        );
        assert_eq!(
            fees(
                0,
                120,
                -60,
                60,
                FeeGrowth {
                    global: q,
                    outside_lower: U256::ZERO,
                    outside_upper: U256::ZERO,
                    last: U256::ZERO,
                    owed: 19
                }
            )
            .unwrap(),
            U256::from(19)
        );
    }

    #[test]
    fn v2_uses_actual_balances_and_pending_fee_dilution_before_redemption() {
        let balances = [U256::from(10100), U256::from(10200)];
        let reserves = [U256::from(10000), U256::from(10000)];
        assert_eq!(
            v2_amounts(
                U256::from(100),
                U256::from(1000),
                balances,
                reserves,
                U256::from(81000000),
                false
            )
            .unwrap(),
            [U256::from(1010), U256::from(1020)]
        );
        assert_eq!(
            v2_amounts(
                U256::from(100),
                U256::from(1000),
                balances,
                reserves,
                U256::from(81000000),
                true
            )
            .unwrap(),
            [U256::from(994), U256::from(1003)]
        );
        assert!(
            v2_amounts(
                U256::from(1001),
                U256::from(1000),
                balances,
                reserves,
                U256::ZERO,
                false
            )
            .is_err()
        );
    }
}
