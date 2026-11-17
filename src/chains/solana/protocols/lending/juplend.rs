use super::accounts::get;
use super::math::*;
use crate::chains::solana::protocols::lp::accounts::{Bytes, key_bytes, pda};
use crate::chains::solana::protocols::lp::{Accounts, required};
use anyhow::{Context, Result, ensure};
use num_bigint::BigUint;
use std::collections::BTreeSet;

pub const EARN: &str = "jup3YeL8QhtSx1e253b2FDvsMNC87fDrgQZivbrndc9";
pub const LIQUIDITY: &str = "jupeiUmn818Jg1ekPURTpr4mFo29p46vygyykFJ3wZC";
pub const REWARDS: &str = "jup7TthsMgcR9Y3L277b8Eo9uboVSmu1utkuXHNUKar";
pub const BORROW: &str = "jupr81YtYssSyPt8jbnGuiWon5f6x9TcDEFxYe3Bdzi";
pub const METADATA: &str = "metaqbxxUerdq28cj1RbAWkYQm3ybzjb6a8bt518x1s";
/// Classic vault balances are normalized to 1e9, including six-decimal tokens.
/// This is separate from exchange-price precision and native mint precision.
pub const BORROW_BALANCE_DECIMALS: u8 = 9;

pub fn metadata_key(mint: &str) -> Result<String> {
    pda(
        METADATA,
        &[b"metadata", &key_bytes(METADATA)?, &key_bytes(mint)?],
    )
}

/// Borrow NFTs revoke their mint authority, but their canonical Metaplex
/// metadata retains the vault admin as update authority. This is a discovery
/// hint only: Position PDA/program/mint checks remain authoritative.
pub fn borrow_metadata_hint(account: &serde_json::Value, mint: &str) -> Result<bool> {
    if account.is_null() || account["owner"].as_str() != Some(METADATA) {
        return Ok(false);
    }
    let Ok(b) = Bytes::account(account, METADATA, None) else {
        return Ok(false);
    };
    let admin = pda(BORROW, &[b"vault_admin"])?;
    Ok(b.u8(0).is_ok_and(|key| key == 4)
        && b.key(33).is_ok_and(|key| key == mint)
        && b.key(1).is_ok_and(|key| key == admin))
}

pub fn reserve_key(mint: &str) -> Result<String> {
    pda(LIQUIDITY, &[b"reserve", &key_bytes(mint)?])
}
pub fn vault_key(seed: &[u8], id: u16) -> Result<String> {
    pda(BORROW, &[seed, &id.to_le_bytes()])
}
pub fn tick_key(id: u16, tick: i32) -> Result<String> {
    ensure!(
        (-16383..=16383).contains(&tick),
        "JupLend tick outside bounds"
    );
    pda(
        BORROW,
        &[b"tick", &id.to_le_bytes(), &(tick + 16383).to_le_bytes()],
    )
}
pub fn history_key(id: u16, tick: i32, generation: u32) -> Result<String> {
    let index = generation.div_ceil(3);
    pda(
        BORROW,
        &[
            b"tick_id_liquidation",
            &id.to_le_bytes(),
            &(tick + 16383).to_le_bytes(),
            &index.to_le_bytes(),
        ],
    )
}
pub fn branch_key(id: u16, branch: u32) -> Result<String> {
    pda(
        BORROW,
        &[b"branch", &id.to_le_bytes(), &branch.to_le_bytes()],
    )
}

#[derive(Debug)]
pub struct EarnState {
    pub mint: String,
    pub receipt: String,
    pub reserve: String,
    pub rewards: String,
    pub data: Bytes,
}
impl EarnState {
    pub fn read(accounts: &Accounts, address: &str) -> Result<Self> {
        let b = get(accounts, address, EARN, "Lending")?;
        let state = Self {
            mint: b.key(8)?,
            receipt: b.key(40)?,
            reserve: b.key(131)?,
            rewards: b.key(75)?,
            data: b,
        };
        ensure!(
            state.receipt == pda(EARN, &[b"f_token_mint", &key_bytes(&state.mint)?])?,
            "JupLend receipt mint PDA mismatch"
        );
        ensure!(
            address
                == pda(
                    EARN,
                    &[
                        b"lending",
                        &key_bytes(&state.mint)?,
                        &key_bytes(&state.receipt)?
                    ]
                )?,
            "JupLend lending state PDA mismatch"
        );
        ensure!(
            state.reserve == reserve_key(&state.mint)?,
            "JupLend reserve PDA mismatch"
        );
        Ok(state)
    }
    pub fn dependencies(&self) -> BTreeSet<String> {
        BTreeSet::from([
            self.mint.clone(),
            self.receipt.clone(),
            self.reserve.clone(),
            self.rewards.clone(),
        ])
    }
}

/// Same rate arithmetic and rounding as liquidity::TokenReserve::calculate_exchange_prices.
pub fn reserve_prices(
    accounts: &Accounts,
    address: &str,
    mint: &str,
    now: u64,
) -> Result<[BigUint; 2]> {
    let b = get(accounts, address, LIQUIDITY, "TokenReserve")?;
    ensure!(b.key(8)? == mint, "JupLend reserve mint mismatch");
    let mut supply = big(b.u64(86)?);
    let mut borrow = big(b.u64(94)?);
    ensure!(
        supply != big(0u8) && borrow != big(0u8),
        "Zero JupLend exchange price"
    );
    let elapsed = now
        .checked_sub(b.u64(78)?)
        .context("JupLend reserve timestamp ahead of snapshot clock")?;
    let rate = u64::from(b.u16(72)?);
    let si = b.u64(104)?;
    let sf = b.u64(112)?;
    let bi = b.u64(120)?;
    let bf = b.u64(128)?;
    if elapsed == 0 || rate == 0 || bi == 0 {
        return Ok([supply, borrow]);
    }
    borrow += ceil(
        &borrow * big(rate) * big(elapsed),
        big(YEAR) * big(10000u32),
    )?;
    if si == 0 {
        return Ok([supply, borrow]);
    }
    let ratio = |a: u64, b: u64| -> BigUint {
        if a == b {
            if a == 0 { big(0u8) } else { big(10000u32) }
        } else {
            big(a.min(b)) * big(10000u32) / big(a.max(b))
        }
    };
    let sr = ratio(si, sf);
    let br = ratio(bi, bf);
    let precision = big(100_000_000_000_000_000u64);
    let mut yield_ratio = if si < sf {
        if sr == big(0u8) {
            return Ok([supply, borrow]);
        }
        big(u64::from(b.u16(76)?)) * (&precision + div(&precision * big(10000u32), sr)?)
            / big(10000u32)
    } else {
        big(u64::from(b.u16(76)?)) * &precision * (big(10000u32) + sr) / big(100_000_000u32)
    };
    let borrow_ratio = if bi < bf {
        &br * &precision / (big(10000u32) + &br)
    } else {
        &precision - (&br * &precision / (big(10000u32) + &br))
    };
    yield_ratio = yield_ratio * borrow_ratio / &precision * big(10000u32) / &precision;
    let fee = b.u16(74)?;
    ensure!(fee <= 10000, "Invalid JupLend interest fee");
    let supply_rate = big(rate) * yield_ratio * big(10000u32 - u32::from(fee));
    supply +=
        &supply * supply_rate * big(elapsed) / (big(YEAR) * big(10000u32)) / big(100_000_000u32);
    Ok([supply, borrow])
}

pub fn earn_exchange(accounts: &Accounts, address: &str, now: u64) -> Result<BigUint> {
    let state = EarnState::read(accounts, address)?;
    let b = &state.data;
    let liquidity_price = reserve_prices(accounts, &state.reserve, &state.mint, now)?[0].clone();
    let old_liquidity = big(b.u64(107)?);
    let old_token = big(b.u64(115)?);
    ensure!(
        old_liquidity != big(0u8) && old_token != big(0u8) && liquidity_price >= old_liquidity,
        "Invalid JupLend Earn exchange prices"
    );
    let mint = required(accounts, &state.receipt)?;
    let supply = mint["data"]["parsed"]["info"]["supply"]
        .as_str()
        .context("JupLend receipt supply missing")?
        .parse::<u64>()?;
    let total_assets = &old_token * big(supply) / big(EXCHANGE);
    let model = get(accounts, &state.rewards, REWARDS, "LendingRewardsRateModel")?;
    ensure!(model.key(8)? == state.mint, "JupLend rewards mint mismatch");
    let mut last = b.u64(123)?;
    ensure!(
        now >= last,
        "JupLend Earn timestamp ahead of snapshot clock"
    );
    let start = model.u64(56)?;
    let duration = model.u64(48)?;
    let end = start
        .checked_add(duration)
        .context("JupLend reward time overflow")?;
    let next_duration = model.u64(72)?;
    let next_amount = model.u64(80)?;
    let return_precision = big(100_000_000_000_000u64);
    let mut reward_return = big(0u8);
    if start > 0 && now >= start && total_assets >= big(model.u64(40)?) && total_assets != big(0u8)
    {
        let cap = big(50_000_000_000_000u64);
        let rate = (big(model.u64(64)?) * &return_precision / &total_assets).min(cap.clone());
        if last < end {
            last = last.max(start);
            let until = now.min(end);
            if until > last {
                reward_return += rate * big(until - last) / big(YEAR);
                last = until;
            }
        }
        if next_amount > 0 && now > end {
            ensure!(next_duration > 0, "Zero JupLend next reward duration");
            let next_end = end
                .checked_add(next_duration)
                .context("JupLend reward time overflow")?;
            let rate = (big(next_amount) * big(YEAR) / big(next_duration) * &return_precision
                / &total_assets)
                .min(cap);
            let from = last.max(end);
            let until = now.min(next_end);
            if until > from {
                reward_return += rate * big(until - from) / big(YEAR);
            }
        }
    }
    let liquidity_return = (liquidity_price - &old_liquidity) * &return_precision / old_liquidity;
    Ok(&old_token + &old_token * (liquidity_return + reward_return) / return_precision)
}

#[derive(Clone, Debug)]
pub struct BorrowState {
    pub vault: u16,
    pub receipt: String,
    pub supply_only: bool,
    pub tick: i32,
    pub generation: u32,
    pub collateral: u64,
    pub dust: u64,
}
impl BorrowState {
    pub fn read(accounts: &Accounts, address: &str) -> Result<Self> {
        let b = get(accounts, address, BORROW, "Position")?;
        let state = Self {
            vault: b.u16(8)?,
            receipt: b.key(14)?,
            supply_only: b.u8(46)? == 1,
            tick: b.i32(47)?,
            generation: b.u32(51)?,
            collateral: b.u64(55)?,
            dust: b.u64(63)?,
        };
        let position_id = b.u32(10)?;
        ensure!(
            address
                == pda(
                    BORROW,
                    &[
                        b"position",
                        &state.vault.to_le_bytes(),
                        &position_id.to_le_bytes()
                    ]
                )?,
            "JupLend Borrow position PDA mismatch"
        );
        ensure!(
            state.receipt
                == pda(
                    BORROW,
                    &[
                        b"position_mint",
                        &state.vault.to_le_bytes(),
                        &position_id.to_le_bytes()
                    ]
                )?,
            "JupLend Borrow receipt PDA mismatch"
        );
        ensure!(b.u8(46)? <= 1, "Invalid JupLend position type");
        Ok(state)
    }
    pub fn config_key(&self) -> Result<String> {
        vault_key(b"vault_config", self.vault)
    }
    pub fn state_key(&self) -> Result<String> {
        vault_key(b"vault_state", self.vault)
    }
}

pub fn liquidation_status(
    accounts: &Accounts,
    pos: &BorrowState,
) -> Result<Option<(bool, u32, u64)>> {
    if pos.supply_only || pos.tick == i32::MIN {
        return Ok(None);
    }
    let tick = get(accounts, &tick_key(pos.vault, pos.tick)?, BORROW, "Tick")?;
    ensure!(
        tick.u16(8)? == pos.vault && tick.i32(10)? == pos.tick,
        "JupLend tick identity mismatch"
    );
    let generation = tick.u32(15)?;
    ensure!(
        generation >= pos.generation,
        "JupLend tick generation regressed"
    );
    if tick.u8(14)? == 0 && generation == pos.generation {
        return Ok(None);
    }
    if generation == pos.generation {
        return Ok(Some((tick.u8(27)? == 1, tick.u32(28)?, tick.u64(32)?)));
    }
    let history = get(
        accounts,
        &history_key(pos.vault, pos.tick, pos.generation)?,
        BORROW,
        "TickIdLiquidation",
    )?;
    ensure!(
        history.u16(8)? == pos.vault
            && history.i32(10)? == pos.tick
            && history.u32(14)? == pos.generation.div_ceil(3),
        "JupLend tick history identity mismatch"
    );
    let at = 18 + ((pos.generation % 3 + 2) % 3) as usize * 13;
    Ok(Some((
        history.u8(at)? == 1,
        history.u32(at + 1)?,
        history.u64(at + 5)?,
    )))
}

/// Return collateral and debt in the vault's normalized 1e9 balance units.
pub fn borrow_amounts(accounts: &Accounts, pos: &BorrowState, now: u64) -> Result<([u64; 2], u16)> {
    let config = get(accounts, &pos.config_key()?, BORROW, "VaultConfig")?;
    let state = get(accounts, &pos.state_key()?, BORROW, "VaultState")?;
    ensure!(
        config.u16(8)? == pos.vault && state.u16(8)? == pos.vault,
        "JupLend vault ID mismatch"
    );
    ensure!(
        config.key(90)? == LIQUIDITY,
        "Unsupported JupLend liquidity deployment"
    );
    ensure!(
        config.u8(25)? <= 1,
        "JupLend smart vaults require additional share accounting"
    );
    let mints = [config.key(154)?, config.key(186)?];
    let current_supply =
        reserve_prices(accounts, &reserve_key(&mints[0])?, &mints[0], now)?[0].clone();
    let current_borrow =
        reserve_prices(accounts, &reserve_key(&mints[1])?, &mints[1], now)?[1].clone();
    ensure!(
        current_supply >= big(state.u64(83)?) && current_borrow >= big(state.u64(91)?),
        "JupLend vault exchange price regressed"
    );
    let old_supply = big(state.u64(99)?);
    let old_borrow = big(state.u64(107)?);
    let scale = big(1_000_000_000_000_000_000u64);
    let mut supply_price = div(
        &old_supply * div(current_supply * &scale, big(state.u64(83)?))?,
        scale.clone(),
    )?;
    let mut borrow_price = ceil(
        &old_borrow * div(current_borrow * &scale, big(state.u64(91)?))?,
        scale,
    )?;
    let elapsed = now
        .checked_sub(state.u64(119)?)
        .context("JupLend vault timestamp ahead of snapshot clock")?;
    for (price, old, rate) in [
        (&mut supply_price, &old_supply, config.i16(10)?),
        (&mut borrow_price, &old_borrow, config.i16(12)?),
    ] {
        let change =
            old * big(elapsed) * big(u32::from(rate.unsigned_abs())) / big(10000u32) / big(YEAR);
        if rate >= 0 {
            *price += change;
        } else {
            *price = sub(price, &change)?;
        }
    }
    let mut collateral = big(pos.collateral);
    let mut debt = if !pos.supply_only && pos.tick != i32::MIN {
        ((ratio_at_tick(pos.tick)? * (big(pos.collateral) + big(1u8))) >> 48usize) + big(1u8)
    } else {
        big(0u8)
    };
    if let Some((fully, mut id, mut factor)) = liquidation_status(accounts, pos)? {
        if fully {
            collateral = big(0u8);
            debt = big(0u8);
        } else {
            let original = debt.clone();
            let mut seen = BTreeSet::new();
            loop {
                ensure!(
                    seen.insert(id) && seen.len() <= 64,
                    "Cyclic/oversized JupLend liquidation branch graph"
                );
                let branch = get(accounts, &branch_key(pos.vault, id)?, BORROW, "Branch")?;
                ensure!(
                    branch.u16(8)? == pos.vault && branch.u32(10)? == id,
                    "JupLend branch identity mismatch"
                );
                if branch.u8(14)? == 2 {
                    factor = factor_multiply(factor, branch.u64(31)?)?;
                    if factor == (1u64 << 50) - 1 {
                        collateral = big(0u8);
                        debt = big(0u8);
                        break;
                    }
                    id = branch.u32(39)?;
                    continue;
                }
                if branch.u8(14)? == 3 {
                    collateral = big(0u8);
                    debt = big(0u8);
                    break;
                }
                ensure!(
                    branch.u8(14)? <= 1,
                    "Unknown JupLend liquidation branch status"
                );
                debt = factor_ratio(original.clone(), branch.u64(31)?, factor)?;
                if debt > original / big(100u32) {
                    debt = debt * big(9999u32) / big(10000u32);
                } else {
                    debt = big(0u8);
                }
                if debt == big(0u8) {
                    collateral = big(0u8);
                    break;
                }
                let ratio = ratio_at_tick(branch.i32(15)?)?;
                let previous = &ratio * big(10000u32) / big(10015u32);
                let partial = branch.u32(19)?;
                ensure!(partial <= 0x3fffffff, "Invalid JupLend branch partials");
                let final_ratio =
                    &previous + (&ratio - &previous) * big(partial) / big(0x3fffffffu32);
                collateral = div(&debt * one(), final_ratio)?;
                break;
            }
        }
    }
    let dust = big(pos.dust);
    debt = if debt > dust { debt - dust } else { big(0u8) };
    Ok((
        [
            u64_value(collateral * supply_price / big(EXCHANGE))?,
            u64_value(ceil(debt * borrow_price, big(EXCHANGE))?)?,
        ],
        config.u16(16)?,
    ))
}
