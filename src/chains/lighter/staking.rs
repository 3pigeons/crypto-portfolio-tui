//! Type 4 pool shares redeem into LIT; pending unlocks have already left the
//! pool. Neither claim is part of spot balances or reported trading equity.
use super::{
    api::{Account, AssetPrice},
    positions::{empty, set_value, validate_symbol},
};
use crate::{
    config::TokenFilter,
    model::{Position, TokenTrust},
};
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

// Lighter's official client uses asset 2 for LIT and account type 4 for staking.
pub(super) const LIT: u16 = 2;

pub(super) fn positions(
    account: &Account,
    pools: &BTreeMap<u64, Account>,
    prices: &BTreeMap<u16, AssetPrice>,
    filter: &TokenFilter,
) -> Result<Vec<Position>> {
    let mut positions = Vec::new();
    for share in account.shares.iter().filter(|s| s.shares_amount > 0) {
        let pool = pools
            .get(&share.public_pool_index)
            .context("Missing held Lighter pool")?;
        if pool.account_type != 4 {
            continue;
        }
        let info = pool
            .pool_info
            .as_ref()
            .context("Missing Lighter staking share supply")?;
        ensure!(
            info.total_shares > 0 && share.shares_amount <= info.total_shares,
            "Invalid Lighter staking share supply"
        );
        let mut seen = BTreeSet::new();
        for asset in &pool.assets {
            validate_symbol(&asset.symbol)?;
            ensure!(
                seen.insert(asset.asset_id),
                "Duplicate Lighter staking pool asset"
            );
            ensure!(
                asset.balance >= Decimal::ZERO
                    && asset.locked_balance >= Decimal::ZERO
                    && asset.locked_balance <= asset.balance,
                "Invalid Lighter staking pool balance"
            );
        }
        let lit = pool
            .assets
            .iter()
            .find(|a| a.asset_id == LIT)
            .context("Missing Lighter staking pool LIT balance")?;
        ensure!(
            lit.symbol == "LIT",
            "Lighter staking token identity mismatch"
        );
        let amount = lit
            .balance
            .checked_mul(Decimal::from(share.shares_amount))
            .and_then(|v| v.checked_div(Decimal::from(info.total_shares)))
            .context("Lighter staking share conversion overflow")?;
        let mut position = lit_position(
            format!("{}:stake:{}", account.index, pool.index),
            format!("Staked LIT · pool #{}", pool.index),
            account.index,
            amount,
            prices,
            filter,
        )?;
        position.accounts.push(pool.index.to_string());
        position.details = format!(
            "Account #{} owns {} of {} raw staking pool #{} shares, backed by {} LIT. Current claim: {} LIT, including rewards already reflected in pool backing. Spot LIT, trading equity, deposit principal and historical rewards are not added again. Gross redemption amount before fees; withdrawal availability is separate.",
            account.index, share.shares_amount, info.total_shares, pool.index, lit.balance, amount,
        );
        // Only a pure LIT pool has a supported share conversion. Keep other
        // claims visible instead of pricing just the supported subset as NAV.
        if pool.total_asset_value != Decimal::ZERO
            || pool.assets.iter().any(|a| {
                a.margin_balance != Decimal::ZERO
                    || (a.asset_id != LIT && a.balance != Decimal::ZERO)
            })
            || pool.positions.iter().any(|p| p.position != Decimal::ZERO)
            || !pool.shares.is_empty()
            || !pool.pending_unlocks.is_empty()
            || !pool.bo_positions.is_empty()
        {
            position.assets_usd = None;
            position.debt_usd = None;
            position.net_usd = None;
            // Unknown holdings can contain liabilities; a LIT asset filter
            // must not hide the unresolved claim.
            position.ignored = false;
            position.valuation_error =
                Some("Staking pool has holdings beyond the supported LIT share conversion".into());
        }
        positions.push(position);
    }
    // Preserve each request and its unlock timestamp. Equal amounts/timestamps
    // can be distinct legitimate requests, so do not deduplicate them.
    for (index, pending) in account
        .pending_unlocks
        .iter()
        .enumerate()
        .filter(|(_, p)| p.asset_index == LIT && p.amount > Decimal::ZERO)
    {
        let mut position = lit_position(
            format!("{}:unstake:{index}", account.index),
            "LIT pending unstake".into(),
            account.index,
            pending.amount,
            prices,
            filter,
        )?;
        position.details = format!(
            "Account #{} · pending unstaking {} LIT · unlock timestamp {} (Unix milliseconds). This claim has left staking pool shares and is counted once, separately from spot LIT and trading equity. It remains pending until the API removes the record.",
            account.index, pending.amount, pending.unlock_timestamp,
        );
        positions.push(position);
    }
    Ok(positions)
}

fn lit_position(
    id: String,
    name: String,
    account: u64,
    amount: Decimal,
    prices: &BTreeMap<u16, AssetPrice>,
    filter: &TokenFilter,
) -> Result<Position> {
    let price = prices
        .get(&LIT)
        .map(|p| {
            ensure!(p.symbol == "LIT", "Lighter staking price identity mismatch");
            Ok::<_, anyhow::Error>(p.index_price.filter(|p| *p > Decimal::ZERO))
        })
        .transpose()?
        .flatten();
    let mut position = empty(id, name);
    position.accounts = vec![account.to_string()];
    position.mint = Some("lighter:2".into());
    position.amount = Some(amount);
    position.trust = Some(TokenTrust::Listed);
    position.ignored = filter.ignore.iter().any(|mint| mint == "lighter:2");
    position.price_usd = price;
    position.price_source = Some("Lighter assetDetails LIT index price / USD reference".into());
    if let Some(price) = price {
        set_value(
            &mut position,
            amount
                .checked_mul(price)
                .context("Lighter staking valuation overflow")?,
        )?;
    }
    Ok(position)
}
