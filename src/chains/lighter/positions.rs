//! Venue accounting. Spot, trading equity and owned pool shares are separate
//! claims. Perp notional, free margin and historical PnL are never added to NAV.
use super::api::{Account, AssetPrice};
use crate::{
    config::TokenFilter,
    model::{Position, TokenTrust},
};
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn validate_symbol(symbol: &str) -> Result<()> {
    ensure!(
        !symbol.is_empty() && symbol.len() <= 64 && !symbol.chars().any(char::is_control),
        "Invalid Lighter asset symbol"
    );
    Ok(())
}

pub(super) fn spot(
    account: &Account,
    prices: &BTreeMap<u16, AssetPrice>,
    filter: &TokenFilter,
) -> Result<Vec<Position>> {
    let mut positions = Vec::new();
    let mut seen = BTreeSet::new();
    for asset in &account.assets {
        ensure!(
            seen.insert(asset.asset_id),
            "Duplicate Lighter account asset"
        );
        validate_symbol(&asset.symbol)?;
        ensure!(
            asset.locked_balance >= Decimal::ZERO
                && asset.locked_balance <= asset.balance.max(Decimal::ZERO),
            "Invalid Lighter locked spot balance"
        );
        // balance already includes reserved spot orders. margin_balance is a
        // separate claim included in trading equity; neither is added here.
        if asset.balance == Decimal::ZERO {
            continue;
        }
        let mint = format!("lighter:{}", asset.asset_id);
        let price = prices
            .get(&asset.asset_id)
            .map(|p| {
                ensure!(
                    p.symbol == asset.symbol,
                    "Lighter asset symbol/identity mismatch"
                );
                Ok::<_, anyhow::Error>(p.index_price.filter(|p| *p > Decimal::ZERO))
            })
            .transpose()?
            .flatten();
        let mut position = empty(
            format!("{}:{}", account.index, asset.asset_id),
            asset.symbol.clone(),
        );
        position.accounts = vec![account.index.to_string()];
        position.mint = Some(mint.clone());
        position.amount = Some(asset.balance);
        position.reserved_amount = Some(asset.locked_balance);
        position.trust = Some(if prices.contains_key(&asset.asset_id) {
            TokenTrust::Listed
        } else {
            TokenTrust::Unverified
        });
        position.ignored = filter.ignore.contains(&mint);
        position.price_usd = price;
        position.price_source = Some("Lighter assetDetails index price / USD reference".into());
        if let Some(price) = price {
            set_value(
                &mut position,
                asset
                    .balance
                    .checked_mul(price)
                    .context("Lighter spot valuation overflow")?,
            )?;
        }
        position.details = format!(
            "Account #{} · asset {} · spot balance {} (includes {} reserved by spot orders). Perp-side margin balance {} is separate and not added here. Collateral mode {}. Listed on Lighter, not an independent token audit.",
            account.index,
            asset.asset_id,
            asset.balance,
            asset.locked_balance,
            asset.margin_balance,
            asset.margin_mode
        );
        positions.push(position);
    }
    Ok(positions)
}

pub(super) fn margin(account: &Account) -> Result<Option<Position>> {
    let mut lines = Vec::new();
    let mut markets = BTreeSet::new();
    let mut open = 0;
    for perp in &account.positions {
        validate_symbol(&perp.symbol)?;
        ensure!(
            markets.insert(perp.market_id),
            "Duplicate Lighter perpetual market"
        );
        ensure!(
            matches!(perp.sign, -1..=1)
                && perp.position >= Decimal::ZERO
                && perp.margin_mode <= 1
                && perp.allocated_margin >= Decimal::ZERO,
            "Invalid Lighter perpetual position"
        );
        if perp.position == Decimal::ZERO {
            continue;
        }
        ensure!(perp.sign != 0, "Open Lighter perpetual lacks a direction");
        open += 1;
        lines.push(format!(
            "{} {} {} · {} · entry {} · notional {} · unrealized PnL {} · liquidation {} · allocated margin {} USDC",
            if perp.sign == 1 { "Long" } else { "Short" }, perp.position, perp.symbol,
            if perp.margin_mode == 0 { "cross" } else { "isolated" }, perp.avg_entry_price,
            perp.position_value, perp.unrealized_pnl, perp.liquidation_price, perp.allocated_margin
        ));
    }
    let multi_asset = account
        .assets
        .iter()
        .any(|a| a.asset_id != 3 && a.margin_balance != Decimal::ZERO);
    if account.total_asset_value == Decimal::ZERO
        && account.collateral == Decimal::ZERO
        && open == 0
        && !multi_asset
        && account.bo_positions.is_empty()
    {
        return Ok(None);
    }
    let mut position = empty(
        format!("account:{}", account.index),
        format!("Account #{} · {open} perps", account.index),
    );
    position.accounts = vec![account.index.to_string()];
    position.price_source = Some("Lighter reported trading equity / USDC reference".into());
    if multi_asset || !account.bo_positions.is_empty() {
        position.valuation_error = Some("Non-USDC margin or binary-option positions need reconciliation with reported equity; trading account left unpriced".into());
    } else {
        set_value(&mut position, account.total_asset_value)?;
    }
    position.details = format!(
        "Account #{} · {} mode · last transaction time {} (microseconds; not response freshness).\nReported trading equity {} USDC; collateral {}; available balance {}. Equity is counted once, including its unrealized PnL. Notional, allocated margin, available balance, realized PnL and funding history are not additional assets. Spot holdings and owned pool shares are separate.\n{}",
        account.index,
        if account.account_trading_mode == 0 {
            "Classic"
        } else {
            "Unified"
        },
        account.transaction_time,
        account.total_asset_value,
        account.collateral,
        account.available_balance,
        lines.join("\n")
    );
    if multi_asset {
        for asset in account
            .assets
            .iter()
            .filter(|a| a.asset_id != 3 && a.margin_balance != Decimal::ZERO)
        {
            position.details.push_str(&format!(
                "\nUnreconciled margin asset {}: {} (asset {}, mode {})",
                asset.symbol, asset.margin_balance, asset.asset_id, asset.margin_mode
            ));
        }
    }
    Ok(Some(position))
}

pub(super) fn pools(account: &Account, pools: &BTreeMap<u64, Account>) -> Result<Vec<Position>> {
    let mut positions = Vec::new();
    let mut seen = BTreeSet::new();
    for share in &account.shares {
        ensure!(
            seen.insert(share.public_pool_index),
            "Duplicate Lighter pool share"
        );
        if share.shares_amount == 0 {
            continue;
        }
        let pool = pools
            .get(&share.public_pool_index)
            .context("Missing held Lighter pool")?;
        // Type 4 shares are LIT custody, valued by the staking reader.
        if pool.account_type == 4 {
            continue;
        }
        let info = pool
            .pool_info
            .as_ref()
            .context("Missing Lighter pool share supply")?;
        ensure!(
            info.total_shares > 0
                && share.shares_amount <= info.total_shares
                && pool.total_asset_value >= Decimal::ZERO
                && (Decimal::ZERO..=Decimal::from(100)).contains(&info.operator_fee),
            "Invalid Lighter pool NAV or share supply"
        );
        let amount = Decimal::from(share.shares_amount);
        let value = pool
            .total_asset_value
            .checked_mul(amount)
            .and_then(|v| v.checked_div(Decimal::from(info.total_shares)))
            .context("Lighter pool share valuation overflow")?;
        let mut position = empty(
            format!("{}:pool:{}", account.index, pool.index),
            format!("Pool #{}", pool.index),
        );
        position.amount = Some(amount);
        position.accounts = vec![account.index.to_string(), pool.index.to_string()];
        position.price_source = Some("Lighter pool equity / total shares · USDC reference".into());
        set_value(&mut position, value)?;
        position.details = format!(
            "Account #{} owns {} of {} raw pool #{} shares. Gross share NAV = reported pool equity {} USDC × owned shares / total shares. Operator fee {}%; estimated redemption/performance fees are not deducted. Pool AUM, pool strategies, deposit principal and pool PnL are not added separately.",
            account.index,
            share.shares_amount,
            info.total_shares,
            pool.index,
            pool.total_asset_value,
            info.operator_fee
        );
        positions.push(position);
    }
    Ok(positions)
}

pub(super) fn unresolved(account: &Account) -> Vec<Position> {
    let unresolved = account
        .pending_unlocks
        .iter()
        .filter(|p| p.asset_index != super::staking::LIT)
        .count();
    if unresolved == 0 {
        return Vec::new();
    }
    let mut position = empty(
        format!("{}:pending-unlocks", account.index),
        format!("Account #{} pending unlocks", account.index),
    );
    position.accounts = vec![account.index.to_string()];
    position.valuation_error = Some(
        "Pending unlocks require balance reconciliation; no additional value is assumed".into(),
    );
    position.details = format!(
        "Account #{} reports {} pending unlock records. Their amounts are not added to spot balances or trading equity without proving whether those totals already include them.",
        account.index, unresolved
    );
    vec![position]
}

pub(super) fn set_value(position: &mut Position, net: Decimal) -> Result<()> {
    position.assets_usd = Some(net.max(Decimal::ZERO));
    position.debt_usd = Some(
        Decimal::ZERO
            .checked_sub(net.min(Decimal::ZERO))
            .context("Lighter debt overflow")?,
    );
    position.net_usd = Some(net);
    Ok(())
}

pub(super) fn empty(id: String, name: String) -> Position {
    Position {
        id,
        name,
        mint: None,
        amount: None,
        accounts: Vec::new(),
        components: Vec::new(),
        valuation_error: None,
        reserved_amount: None,
        assets_usd: None,
        debt_usd: None,
        net_usd: None,
        price_usd: None,
        price_slot: None,
        price_source: None,
        details: String::new(),
        ignored: false,
        trust: None,
        ltv: None,
        liquidation_ltv: None,
    }
}
