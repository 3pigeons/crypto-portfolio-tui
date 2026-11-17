//! Resolve account keys required to value a discovered liquidity position.
use super::accounts;
use super::accounts::{Pool, PoolKind, PositionKind, PositionState, tick_address};
use anyhow::Result;
use serde_json::Value;
use std::collections::BTreeSet;

use super::{Accounts, DiscoveredPosition, required};
pub(crate) fn dependencies(
    plan: &DiscoveredPosition,
    accounts: &Accounts,
) -> Result<BTreeSet<String>> {
    let mut keys = BTreeSet::from([plan.address.clone(), plan.pool.clone()]);
    if let Some((bundle, _)) = &plan.bundle {
        keys.insert(bundle.clone());
    }
    if accounts.get(&plan.pool).is_none_or(Value::is_null) {
        return Ok(keys);
    }
    let pool = Pool::parse(
        plan.protocol,
        &plan.program,
        required(accounts, &plan.pool)?,
    )?;
    keys.extend(pool.mints.clone());
    match &pool.kind {
        PoolKind::Constant {
            vaults,
            open_orders,
            ..
        } => {
            keys.extend(vaults.clone());
            if let Some((address, _, _)) = open_orders {
                keys.insert(address.clone());
            }
        }
        PoolKind::Concentrated { spacing, .. } => {
            let position = PositionState::parse(
                plan.protocol,
                &plan.program,
                required(accounts, &plan.address)?,
            )?;
            if let PositionKind::Concentrated {
                liquidity,
                lower,
                upper,
                ..
            } = position.kind
                && liquidity > 0
            {
                for tick in [lower, upper] {
                    keys.insert(tick_address(
                        plan.protocol,
                        &plan.program,
                        &plan.pool,
                        tick,
                        *spacing,
                    )?);
                }
            }
        }
        PoolKind::Dlmm { .. } => {
            let position = PositionState::parse(
                plan.protocol,
                &plan.program,
                required(accounts, &plan.address)?,
            )?;
            if let PositionKind::Dlmm { lower, upper, .. } = position.kind {
                let pool = accounts::key_bytes(&plan.pool)?;
                for index in lower.div_euclid(70)..=upper.div_euclid(70) {
                    keys.insert(accounts::pda(
                        &plan.program,
                        &[b"bin_array", &pool, &i64::from(index).to_le_bytes()],
                    )?);
                }
            }
        }
        PoolKind::Damm { .. } => {}
    }
    Ok(keys)
}
