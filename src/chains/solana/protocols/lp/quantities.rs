//! Exact LP claims for constant-product, concentrated and bin liquidity.
use super::ZERO;
use super::accounts;
use super::accounts::{
    Bytes, Pool, PoolKind, PositionKind, PositionState, Protocol, tick_address, tick_growth,
};
use anyhow::{Context, Result, ensure};
use num_bigint::BigUint;

use super::{Accounts, DiscoveredPosition, math, raw_amount, required, token_info};
pub(crate) fn quantities(
    plan: &DiscoveredPosition,
    pool: &Pool,
    position: Option<&PositionState>,
    accounts: &Accounts,
    shares: u64,
    wallet: &str,
) -> Result<([u64; 2], [u64; 2], Vec<String>)> {
    let mut notices = Vec::new();
    let result = match (&pool.kind, position.map(|p| &p.kind)) {
        (
            PoolKind::Constant {
                receipt,
                supply,
                vaults,
                deductions,
                open_orders,
            },
            None,
        ) => {
            ensure!(
                Some(receipt) == plan.receipt.as_ref(),
                "LP receipt mint mismatch"
            );
            let mut amounts = [0u64; 2];
            for i in 0..2 {
                let info = token_info(required(accounts, &vaults[i])?)
                    .context("LP vault is not a parsed token account")?;
                ensure!(
                    info["mint"].as_str() == Some(&pool.mints[i]),
                    "LP vault mint mismatch"
                );
                amounts[i] = raw_amount(info)?;
            }
            if let Some((address, program, market)) = open_orders {
                let orders = Bytes::account(required(accounts, address)?, program, None)?;
                ensure!(
                    orders.slice(0, 5)? == b"serum" && orders.key(13)? == *market,
                    "Invalid Raydium open orders account"
                );
                amounts[0] = amounts[0]
                    .checked_add(orders.u64(85)?)
                    .context("Open orders balance overflow")?;
                amounts[1] = amounts[1]
                    .checked_add(orders.u64(101)?)
                    .context("Open orders balance overflow")?;
            }
            for i in 0..2 {
                amounts[i] = math::share(
                    amounts[i]
                        .checked_sub(deductions[i])
                        .context("LP fees exceed vault reserves")?,
                    shares.into(),
                    (*supply).into(),
                )?;
            }
            (amounts, [0, 0])
        }
        (
            PoolKind::Concentrated {
                sqrt,
                tick,
                spacing,
                growth,
            },
            Some(PositionKind::Concentrated {
                liquidity,
                lower,
                upper,
                checkpoint,
                owed,
                reward_owed,
            }),
        ) => {
            ensure!(
                lower < upper
                    && (-443636..=443636).contains(lower)
                    && (-443636..=443636).contains(upper),
                "Invalid CLMM position range"
            );
            let tick_sqrt = |t| {
                if plan.protocol == Protocol::Orca {
                    Ok(orca_whirlpools_core::tick_index_to_sqrt_price(t))
                } else {
                    math::ray_sqrt(t)
                }
            };
            let principal = math::concentrated(
                *liquidity,
                *sqrt,
                tick_sqrt(*lower)?,
                tick_sqrt(*upper)?,
                false,
            )?;
            let fees = if *liquidity == 0 {
                *owed
            } else {
                let lower_key =
                    tick_address(plan.protocol, &plan.program, &plan.pool, *lower, *spacing)?;
                let upper_key =
                    tick_address(plan.protocol, &plan.program, &plan.pool, *upper, *spacing)?;
                let outside_lower = tick_growth(
                    required(accounts, &lower_key)?,
                    plan.protocol,
                    &plan.program,
                    &plan.pool,
                    *lower,
                    *spacing,
                )?;
                let outside_upper = tick_growth(
                    required(accounts, &upper_key)?,
                    plan.protocol,
                    &plan.program,
                    &plan.pool,
                    *upper,
                    *spacing,
                )?;
                let mut fees = [0; 2];
                for i in 0..2 {
                    fees[i] = math::growth_fee(
                        *liquidity,
                        math::inside_growth(
                            growth[i],
                            outside_lower[i],
                            outside_upper[i],
                            *tick,
                            *lower,
                            *upper,
                        )
                        .wrapping_sub(checkpoint[i]),
                        64,
                        owed[i],
                    )?;
                }
                fees
            };
            // Reward emissions require clock/reward growth accounting; never substitute
            // stale position checkpoints as a current reward valuation.
            if *reward_owed || has_clmm_rewards(plan, accounts)? {
                notices.push(format!(
                    "{} liquidity/trading fees included; farming rewards are not yet valued",
                    plan.protocol.label()
                ));
            }
            (principal, fees)
        }
        (
            PoolKind::Dlmm { rewards },
            Some(PositionKind::Dlmm {
                lower,
                upper,
                fee_owner,
                data,
                ..
            }),
        ) => {
            if *rewards {
                notices.push("Meteora DLMM farming rewards are not yet valued".into());
            }
            if fee_owner != ZERO && fee_owner != wallet {
                notices.push(
                    "DLMM trading fees belong to a separate fee owner; excluded from this wallet"
                        .into(),
                );
            }
            dlmm_quantities(
                plan,
                data,
                *lower,
                *upper,
                accounts,
                fee_owner == ZERO || fee_owner == wallet,
            )?
        }
        (
            PoolKind::Damm {
                sqrt,
                min,
                max,
                liquidity: supply,
                compound,
                growth,
                rewards,
            },
            Some(PositionKind::Damm {
                liquidity,
                permanent,
                checkpoint,
                owed,
            }),
        ) => {
            let principal = if let Some(amounts) = compound {
                [
                    math::share(amounts[0], *liquidity, *supply)?,
                    math::share(amounts[1], *liquidity, *supply)?,
                ]
            } else {
                math::concentrated(*liquidity, *sqrt, *min, *max, true)?
            };
            let total = liquidity
                .checked_add(*permanent)
                .context("DAMM fee liquidity overflow")?;
            let mut fees = [0; 2];
            let modulus = BigUint::from(1u8) << 256usize;
            for i in 0..2 {
                let delta = (&growth[i] + &modulus - &checkpoint[i]) % &modulus;
                let earned: u64 = ((delta * BigUint::from(total)) >> 128usize)
                    .try_into()
                    .context("DAMM trading fee overflow")?;
                fees[i] = owed[i].checked_add(earned).context("DAMM fee overflow")?;
            }
            if *permanent > 0 {
                notices.push("DAMM permanently locked principal excluded; its claimable trading fees are included".into());
            }
            if *rewards {
                notices.push("Meteora DAMM v2 farming rewards are not yet valued".into());
            }
            (principal, fees)
        }
        _ => anyhow::bail!("LP position/pool type mismatch"),
    };
    Ok((result.0, result.1, notices))
}

fn has_clmm_rewards(plan: &DiscoveredPosition, accounts: &Accounts) -> Result<bool> {
    let b = Bytes::account(required(accounts, &plan.pool)?, &plan.program, None)?;
    let (start, size) = if plan.protocol == Protocol::Orca {
        (269, 128)
    } else {
        (397, 169)
    };
    // Mint occupies the first 32 bytes for Orca; Raydium puts it after its rate counters.
    for i in 0..3 {
        let offset = start
            + i * size
            + if plan.protocol == Protocol::Orca {
                0
            } else {
                57
            };
        if b.slice(offset, 32)?.iter().any(|v| *v != 0) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn dlmm_quantities(
    plan: &DiscoveredPosition,
    data: &Bytes,
    lower: i32,
    upper: i32,
    accounts: &Accounts,
    include_fees: bool,
) -> Result<([u64; 2], [u64; 2])> {
    let mut principal = [0u64; 2];
    let mut fees = [0u64; 2];
    let pool = accounts::key_bytes(&plan.pool)?;
    for (i, bin_id) in (lower..=upper).enumerate() {
        let (share, fee_at) = if i < 70 {
            (data.u128(72 + i * 16)?, 4552 + i * 48)
        } else {
            (
                data.u128(8120 + (i - 70) * 112)?,
                8120 + (i - 70) * 112 + 64,
            )
        };
        let index = i64::from(bin_id.div_euclid(70));
        let key = accounts::pda(&plan.program, &[b"bin_array", &pool, &index.to_le_bytes()])?;
        let bin_array = Bytes::account(required(accounts, &key)?, &plan.program, Some("BinArray"))?;
        ensure!(
            bin_array.key(24)? == plan.pool && bin_array.u64(8)? == index as u64,
            "DLMM bin array identity mismatch"
        );
        let at = 56 + bin_id.rem_euclid(70) as usize * 144;
        let supply = bin_array.u128(at + 32)?;
        for j in 0..2 {
            principal[j] = principal[j]
                .checked_add(math::share(bin_array.u64(at + j * 8)?, share, supply)?)
                .context("DLMM principal overflow")?;
            if include_fees {
                let growth = bin_array.u128(at + 80 + j * 16)?;
                let checkpoint = data.u128(fee_at + j * 16)?;
                let fee = math::growth_fee(
                    share >> 64,
                    growth.wrapping_sub(checkpoint),
                    64,
                    data.u64(fee_at + 32 + j * 8)?,
                )?;
                fees[j] = fees[j].checked_add(fee).context("DLMM fee overflow")?;
            }
        }
    }
    Ok((principal, fees))
}
