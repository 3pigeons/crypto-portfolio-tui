//! Project0 / mrgnLend v2: I80F48 shares, bank indices, interest and borrow premium.
use super::math::*;
use super::{accounts::get, juplend};
use crate::chains::solana::protocols::lp::Accounts;
use crate::chains::solana::protocols::lp::accounts::Bytes;
use anyhow::{Result, ensure};
use num_bigint::BigUint;

pub const PROGRAM: &str = "MFv2hWf31Z9kbCa1snEPYctwafyhdvnV7FZnsebVacA";
pub const KAMINO: &str = "KLend2g3cP87fffoy8q1mQqGKjrxjC8boSyAYavgmjD";
pub const DRIFT: &str = "dRiftyHA39MWEi3m9aunc5MzRF1JYuBsbn6VPcn33UH";
pub const SOLEND: &str = "So1endDq2YkqhipRh3WViPa8hdiSpxWy6z3Z6tMCpAo";

fn fixed(b: &Bytes, at: usize) -> Result<BigUint> {
    let bits = b.u128(at)?;
    ensure!(
        bits <= i128::MAX as u128,
        "Negative Project0 share/rate in on-chain state"
    );
    Ok(big(bits))
}

#[derive(Debug)]
pub struct Balance {
    pub bank: String,
    pub assets: BigUint,
    pub liabilities: BigUint,
    pub premium_rate: u32,
    pub premium: BigUint,
    pub updated: u64,
}
#[derive(Debug)]
pub struct MarginAccount {
    pub group: String,
    pub owner: String,
    pub balances: Vec<Balance>,
}
impl MarginAccount {
    pub fn read(accounts: &Accounts, address: &str) -> Result<Self> {
        let b = get(accounts, address, PROGRAM, "MarginfiAccount")?;
        b.slice(0, 1808)?;
        let mut balances = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..16 {
            let at = 72 + i * 104;
            if b.u8(at)? == 0 {
                continue;
            }
            let bank = b.key(at + 1)?;
            ensure!(seen.insert(bank.clone()), "Duplicate Project0 bank balance");
            balances.push(Balance {
                bank,
                assets: fixed(&b, at + 40)?,
                liabilities: fixed(&b, at + 56)?,
                premium_rate: b.u32(at + 36)?,
                premium: fixed(&b, at + 72)?,
                updated: b.u64(at + 88)?,
            });
        }
        Ok(Self {
            group: b.key(8)?,
            owner: b.key(40)?,
            balances,
        })
    }
}

#[derive(Debug)]
pub struct Bank {
    pub mint: String,
    pub decimals: u8,
    pub group: String,
    pub tag: u8,
    pub integration: String,
    pub data: Bytes,
}
impl Bank {
    pub fn read(accounts: &Accounts, address: &str) -> Result<Self> {
        let b = get(accounts, address, PROGRAM, "Bank")?;
        b.slice(0, 1656)?;
        let state = Self {
            mint: b.key(8)?,
            decimals: b.u8(40)?,
            group: b.key(41)?,
            tag: b.u8(785)?,
            integration: b.key(1560)?,
            data: b,
        };
        ensure!(state.decimals < 24, "Unsupported Project0 token decimals");
        Ok(state)
    }
    pub fn indices(&self, accounts: &Accounts, now: u64) -> Result<[BigUint; 2]> {
        let b = &self.data;
        let assets = fixed(b, 80)?;
        let liabilities = fixed(b, 96)?;
        // Integration banks earn through their venue multiplier, not native-bank borrowing.
        if self.tag > 2 {
            return Ok([assets, liabilities]);
        }
        let updated = b.i64(288)?;
        ensure!(
            updated >= 0 && now >= updated as u64,
            "Project0 bank timestamp ahead of snapshot clock"
        );
        let mut elapsed = now - updated as u64;
        // Later program versions freeze native interest for circuit-breaker halt spans.
        let halt_start = b.i64(1760).unwrap_or(0).max(0) as u64;
        let halt_end = b.i64(1768).unwrap_or(0).max(0) as u64;
        let overlap = if halt_end > 0 {
            halt_end
                .min(now)
                .saturating_sub(halt_start.max(updated as u64))
        } else {
            0
        };
        elapsed = elapsed.saturating_sub(overlap.saturating_add(b.u64(1840).unwrap_or(0)));
        if elapsed == 0 {
            return Ok([assets, liabilities]);
        }
        let total_assets = qmul(&fixed(b, 272)?, &assets);
        let total_liabilities = qmul(&fixed(b, 256)?, &liabilities);
        if total_assets == big(0u8) || total_liabilities == big(0u8) {
            return Ok([assets, liabilities]);
        }
        let utilization = qdiv(&total_liabilities, &total_assets)?;
        let base = self.base_rate(&utilization)?;
        let lending = qmul(&base, &utilization);
        let group = get(accounts, &self.group, PROGRAM, "MarginfiGroup")?;
        let mut fee_rate = fixed(b, 432)? + fixed(b, 464)?;
        let mut fee_fixed = fixed(b, 416)? + fixed(b, 448)?;
        if group.u64(40)? & 1 != 0 {
            fee_fixed += fixed(&group, 80)?;
            fee_rate += fixed(&group, 96)?;
        }
        let borrowing = qmul(&base, &(one() + fee_rate)) + fee_fixed;
        let update = |index: &BigUint, rate: BigUint| {
            qmul(index, &(one() + rate * big(elapsed) / big(YEAR)))
        };
        Ok([update(&assets, lending), update(&liabilities, borrowing)])
    }
    fn base_rate(&self, utilization: &BigUint) -> Result<BigUint> {
        let b = &self.data;
        let kind = b.u8(544)?;
        if kind == 0 {
            // Legacy marginfi curve, retained for accounts not migrated to the new model.
            let optimal = fixed(b, 368)?;
            let plateau = fixed(b, 384)?;
            let maximum = fixed(b, 400)?;
            if utilization <= &optimal {
                return Ok(qmul(&qdiv(utilization, &optimal)?, &plateau));
            }
            return Ok(qmul(
                &qdiv(&sub(utilization, &optimal)?, &sub(&one(), &optimal)?)?,
                &sub(&maximum, &plateau)?,
            ) + plateau);
        }
        ensure!(kind == 1, "Unsupported Project0 interest curve");
        let mut x = big(0u8);
        let mut y = encoded_rate(b.u32(496)?);
        let utilization = utilization.min(&one()).clone();
        for i in 0..6 {
            let (next_x, next_y) = if i == 5 {
                (one(), encoded_rate(b.u32(500)?))
            } else {
                let at = 504 + i * 8;
                let raw = b.u32(at)?;
                if raw == 0 {
                    continue;
                }
                (
                    big(raw) * one() / big(u32::MAX),
                    encoded_rate(b.u32(at + 4)?),
                )
            };
            ensure!(
                next_x > x && next_y >= y,
                "Invalid Project0 interest curve points"
            );
            if utilization <= next_x {
                let proportion = qdiv(&sub(&utilization, &x)?, &sub(&next_x, &x)?)?;
                return Ok(&y + qmul(&sub(&next_y, &y)?, &proportion));
            }
            x = next_x;
            y = next_y;
        }
        Ok(y)
    }
    pub fn quantities(&self, balance: &Balance, accounts: &Accounts, now: u64) -> Result<[u64; 2]> {
        let indices = self.indices(accounts, now)?;
        // Match Balance::is_empty: fewer than one I80F48 share is protocol
        // residue. Apply this before indices and rounding to native token units.
        let assets = if balance.assets < one() {
            big(0u8)
        } else {
            qmul(&balance.assets, &indices[0])
        };
        let has_liabilities = balance.liabilities >= one();
        let mut debt = if has_liabilities {
            qmul(&balance.liabilities, &indices[1])
        } else {
            big(0u8)
        };
        if self.data.u64(840)? & 8192 != 0 && has_liabilities {
            let activated = self.data.i64(1856)?.max(0) as u64;
            let elapsed = if balance.updated == 0 {
                0
            } else {
                now.saturating_sub(balance.updated.max(activated))
            };
            let years = big(elapsed) * one() / big(YEAR);
            debt +=
                &balance.premium + qmul(&qmul(&debt, &encoded_rate(balance.premium_rate)), &years);
        }
        let assets = if self.tag == 6 {
            let market = juplend::EarnState::read(accounts, &self.integration)?;
            ensure!(
                market.mint == self.mint,
                "Project0 JupLend integration mint mismatch"
            );
            assets * juplend::earn_exchange(accounts, &self.integration, now)? / big(EXCHANGE)
        } else if (3..=5).contains(&self.tag) {
            ensure!(
                debt == big(0u8),
                "Unexpected liability in Project0 deposit-only venue bank"
            );
            let (numerator, denominator) = self.venue_ratio(accounts)?;
            assets * numerator / denominator
        } else {
            assets
        };
        Ok([q_amount(assets, false)?, q_amount(debt, true)?])
    }

    fn venue_account(&self, accounts: &Accounts) -> Result<Bytes> {
        match self.tag {
            3 => get(accounts, &self.integration, KAMINO, "Reserve"),
            4 => get(accounts, &self.integration, DRIFT, "SpotMarket"),
            5 => Bytes::account(
                crate::chains::solana::protocols::lp::required(accounts, &self.integration)?,
                SOLEND,
                None,
            ),
            _ => anyhow::bail!("Not a published-index venue bank"),
        }
    }

    // These are the venue's published on-chain indices at S. Pending venue
    // interest/rewards are not projected; the source reports an older checkpoint.
    fn venue_ratio(&self, accounts: &Accounts) -> Result<(BigUint, BigUint)> {
        let b = self.venue_account(accounts)?;
        let ratio = match self.tag {
            3 => {
                ensure!(
                    b.key(128)? == self.mint && b.u64(272)? == self.decimals as u64,
                    "Project0 Kamino reserve mint mismatch"
                );
                let precision = big(1u8) << 60usize;
                let total = big(b.u64(224)?) * &precision + big(b.u128(232)?);
                let fees = big(b.u128(344)?) + big(b.u128(360)?) + big(b.u128(376)?);
                (sub(&total, &fees)?, big(b.u64(2592)?) * precision)
            }
            4 => {
                ensure!(
                    b.key(72)? == self.mint
                        && b.u32(680)? == self.decimals as u32
                        && self.decimals <= 19,
                    "Project0 Drift spot market mint mismatch"
                );
                // Drift stores scaled balances with 1e9 precision, independently
                // of the mint's decimals; deposit interest itself has 1e10 precision.
                (big(b.u128(464)?), big(10u8).pow(19 - self.decimals as u32))
            }
            5 => {
                ensure!(
                    b.u8(0)? == 1 && b.key(42)? == self.mint && b.u8(74)? == self.decimals,
                    "Project0 Solend reserve version/mint mismatch"
                );
                let precision = big(1_000_000_000_000_000_000u64);
                let total = big(b.u64(171)?) * &precision + big(b.u128(179)?);
                (
                    sub(&total, &big(b.u128(373)?))?,
                    big(b.u64(259)?) * precision,
                )
            }
            _ => unreachable!(),
        };
        ensure!(ratio.1 != big(0u8), "Zero Project0 venue receipt supply");
        Ok(ratio)
    }

    pub fn checkpoint_notice(
        &self,
        accounts: &Accounts,
        slot: u64,
        now: u64,
    ) -> Result<Option<String>> {
        if !(3..=5).contains(&self.tag) {
            return Ok(None);
        }
        let b = self.venue_account(accounts)?;
        let (venue, checkpoint, current, unit) = match self.tag {
            3 => ("Kamino", b.u64(16)?, slot, "slot"),
            4 => ("Drift", b.u64(568)?, now, "timestamp"),
            5 => ("Solend", b.u64(1)?, slot, "slot"),
            _ => unreachable!(),
        };
        ensure!(
            checkpoint <= current,
            "Project0 venue checkpoint is ahead of snapshot"
        );
        Ok((checkpoint < current).then(|| format!("Project0 {venue} bank {}: published conversion index last updated at {unit} {checkpoint}; pending venue interest/rewards are excluded", self.integration)))
    }
}

fn encoded_rate(rate: u32) -> BigUint {
    (big(rate) * one() / big(u32::MAX)) * big(10u8)
}
