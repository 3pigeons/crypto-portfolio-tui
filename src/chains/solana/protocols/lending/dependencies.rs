//! Account dependencies for each lending plan.
use crate::chains::solana::protocols::lp::Accounts;
use anyhow::{Result, ensure};
use serde_json::Value;
use std::collections::BTreeSet;

use super::{
    LendingPlan,
    accounts::{CLOCK, get},
    juplend, project0,
};
pub(crate) fn dependencies(plan: &LendingPlan, accounts: &Accounts) -> Result<BTreeSet<String>> {
    let mut keys = BTreeSet::from([plan.address().to_owned(), CLOCK.to_owned()]);
    match plan {
        LendingPlan::JupEarn { address, receipt } => {
            keys.insert(receipt.clone());
            if accounts.get(address).is_none_or(Value::is_null) {
                return Ok(keys);
            }
            let market = juplend::EarnState::read(accounts, address)?;
            ensure!(
                &market.receipt == receipt,
                "JupLend Earn receipt changed during discovery"
            );
            keys.extend(market.dependencies());
        }
        LendingPlan::Project0 { address } => {
            let margin = project0::MarginAccount::read(accounts, address)?;
            keys.insert(margin.group.clone());
            for balance in &margin.balances {
                keys.insert(balance.bank.clone());
                if accounts.get(&balance.bank).is_none_or(Value::is_null) {
                    continue;
                }
                let bank = project0::Bank::read(accounts, &balance.bank)?;
                ensure!(bank.group == margin.group, "Project0 bank/group mismatch");
                keys.insert(bank.mint.clone());
                if (3..=6).contains(&bank.tag) {
                    keys.insert(bank.integration.clone());
                    if bank.tag == 6
                        && accounts
                            .get(&bank.integration)
                            .is_some_and(|v| !v.is_null())
                    {
                        keys.extend(
                            juplend::EarnState::read(accounts, &bank.integration)?.dependencies(),
                        );
                    }
                }
            }
        }
        LendingPlan::JupBorrow { address, receipt } => {
            let pos = juplend::BorrowState::read(accounts, address)?;
            ensure!(
                &pos.receipt == receipt,
                "JupLend Borrow receipt changed during discovery"
            );
            keys.extend([pos.config_key()?, pos.state_key()?, pos.receipt.clone()]);
            let config_key = pos.config_key()?;
            if accounts.get(&config_key).is_none_or(Value::is_null) {
                return Ok(keys);
            }
            let config = get(accounts, &config_key, juplend::BORROW, "VaultConfig")?;
            if config.u8(25)? > 1 {
                return Ok(keys);
            }
            for mint in [config.key(154)?, config.key(186)?] {
                keys.insert(juplend::reserve_key(&mint)?);
                keys.insert(mint);
            }
            if !pos.supply_only && pos.tick != i32::MIN {
                let tick_key = juplend::tick_key(pos.vault, pos.tick)?;
                keys.insert(tick_key.clone());
                if accounts.get(&tick_key).is_none_or(Value::is_null) {
                    return Ok(keys);
                }
                let tick = get(accounts, &tick_key, juplend::BORROW, "Tick")?;
                if tick.u32(15)? > pos.generation {
                    let history = juplend::history_key(pos.vault, pos.tick, pos.generation)?;
                    keys.insert(history.clone());
                    if accounts.get(&history).is_none_or(Value::is_null) {
                        return Ok(keys);
                    }
                }
                if let Some((fully, mut branch, _)) = juplend::liquidation_status(accounts, &pos)?
                    && !fully
                {
                    let mut seen = BTreeSet::new();
                    loop {
                        ensure!(
                            seen.insert(branch) && seen.len() <= 64,
                            "Cyclic/oversized JupLend branch dependencies"
                        );
                        let key = juplend::branch_key(pos.vault, branch)?;
                        keys.insert(key.clone());
                        if accounts.get(&key).is_none_or(Value::is_null) {
                            return Ok(keys);
                        }
                        let data = get(accounts, &key, juplend::BORROW, "Branch")?;
                        if data.u8(14)? != 2 {
                            break;
                        }
                        branch = data.u32(39)?;
                    }
                }
            }
        }
    }
    Ok(keys)
}
