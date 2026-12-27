//! Decode lending principal, accrued interest and debt at the final slot.
use super::math::*;
use crate::{
    chains::solana::{
        Solana,
        jupiter::{Registry, trust},
        protocols::lp::{Accounts, required, token_info},
    },
    model::{AssetComponent, Position, SourceSnapshot},
};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

use super::{
    LendingPlan,
    accounts::{clock_time, get, mint_decimals, receipt_amount, symbol},
    dependencies, juplend, project0,
};
impl Solana {
    pub fn parse_lending_snapshot(
        &self,
        keys: &[String],
        result: &Value,
        minimum_slot: u64,
        plans: &[LendingPlan],
        registry: Option<&Registry>,
    ) -> Result<Vec<SourceSnapshot>> {
        let observed = crate::chains::solana::snapshot::Slots::parse(result)?;
        let slot = observed.last;
        ensure!(
            observed.first >= minimum_slot,
            "Lending snapshot slot regressed"
        );
        let values = result["value"]
            .as_array()
            .context("Invalid lending snapshot response")?;
        ensure!(
            values.len() == keys.len(),
            "Incomplete lending snapshot response"
        );
        if plans.is_empty() {
            return Ok(Vec::new());
        }
        let accounts: Accounts = keys.iter().cloned().zip(values.iter().cloned()).collect();
        let now = clock_time(&accounts, observed)?;
        let mut sources = BTreeMap::<(String, String), SourceSnapshot>::new();
        let mut seen = BTreeSet::new();
        for plan in plans {
            ensure!(seen.insert(plan.address()), "Duplicate lending position");
            if accounts
                .get(plan.address())
                .context("Lending position absent from final inventory")?
                .is_null()
            {
                continue;
            }
            let deps = dependencies(plan, &accounts)?;
            for key in &deps {
                required(&accounts, key)?;
            }
            for wallet in &self.config.wallets {
                let (protocol, name, legs, error, threshold, ignored, notices) = match plan {
                    LendingPlan::JupEarn { address, receipt } => {
                        let market = juplend::EarnState::read(&accounts, address)?;
                        let amount = receipt_amount(&accounts, &wallet.address, receipt)?;
                        if amount == 0 {
                            continue;
                        }
                        ensure!(
                            mint_decimals(&accounts, receipt)? == market.data.u8(74)?
                                && mint_decimals(&accounts, &market.mint)? == market.data.u8(74)?,
                            "JupLend Earn token decimals mismatch"
                        );
                        let amount = u64_value(
                            big(amount) * juplend::earn_exchange(&accounts, address, now)?
                                / big(EXCHANGE),
                        )?;
                        (
                            "JupLend",
                            format!(
                                "Earn {} ({})",
                                if receipt == "7GxATsNMnaC88vdwd2t3mwrFuQwwGvmYPrUQ4D6FotXk" {
                                    "JUICED".into()
                                } else {
                                    symbol(receipt, registry)
                                },
                                symbol(&market.mint, registry)
                            ),
                            vec![(market.mint, amount, "collateral")],
                            None,
                            None,
                            self.filter.ignore.contains(receipt),
                            Vec::new(),
                        )
                    }
                    LendingPlan::JupBorrow { address, receipt } => {
                        let held = receipt_amount(&accounts, &wallet.address, receipt)?;
                        if held == 0 {
                            continue;
                        }
                        ensure!(
                            held == 1 && mint_decimals(&accounts, receipt)? == 0,
                            "JupLend Borrow receipt must be one NFT"
                        );
                        let pos = juplend::BorrowState::read(&accounts, address)?;
                        let config = get(
                            &accounts,
                            &pos.config_key()?,
                            juplend::BORROW,
                            "VaultConfig",
                        )?;
                        if config.u8(25)? > 1 {
                            ("JupLend",format!("Borrow vault {}",pos.vault),Vec::new(),Some("JupLend smart vault share conversion is not supported; collateral and debt remain unpriced".into()),None,false,Vec::new())
                        } else {
                            let (amounts, threshold) =
                                juplend::borrow_amounts(&accounts, &pos, now)?;
                            let collateral = config.key(154)?;
                            let debt = config.key(186)?;
                            (
                                "JupLend",
                                format!(
                                    "Borrow {}/{}",
                                    symbol(&collateral, registry),
                                    symbol(&debt, registry)
                                ),
                                vec![
                                    (collateral, amounts[0], "collateral"),
                                    (debt, amounts[1], "debt"),
                                ],
                                None,
                                Some(Decimal::from(threshold) / Decimal::from(1000)),
                                false,
                                Vec::new(),
                            )
                        }
                    }
                    LendingPlan::Project0 { address } => {
                        let margin = project0::MarginAccount::read(&accounts, address)?;
                        if margin.owner != wallet.address {
                            continue;
                        }
                        let mut legs = Vec::new();
                        let mut errors = Vec::new();
                        let mut notices = Vec::new();
                        for balance in &margin.balances {
                            let bank = project0::Bank::read(&accounts, &balance.bank)?;
                            ensure!(
                                bank.group == margin.group
                                    && mint_decimals(&accounts, &bank.mint)? == bank.decimals,
                                "Project0 bank group/mint mismatch"
                            );
                            if bank.tag > 6
                                && (balance.assets != big(0u8) || balance.liabilities != big(0u8))
                            {
                                errors.push(format!("Bank {} uses unsupported Project0 venue tag {}; account remains unpriced",balance.bank,bank.tag));
                                continue;
                            }
                            let amounts = bank.quantities(balance, &accounts, now)?;
                            if let Some(notice) = bank.checkpoint_notice(&accounts, slot, now)? {
                                notices.push(notice);
                            }
                            for (i, kind) in ["collateral", "debt"].into_iter().enumerate() {
                                if amounts[i] > 0 {
                                    legs.push((bank.mint.clone(), amounts[i], kind));
                                }
                            }
                            if bank.data.u64(848)? > 0 && bank.data.u64(840)? & 3 != 0 {
                                notices.push("Project0 emission rewards are excluded".into());
                            }
                        }
                        (
                            "Project0",
                            "Margin account".into(),
                            legs,
                            (!errors.is_empty()).then(|| errors.join("; ")),
                            None,
                            false,
                            notices,
                        )
                    }
                };
                let mut components = Vec::new();
                for (mint, amount, kind) in legs.into_iter().filter(|(_, amount, _)| *amount > 0) {
                    let native_decimals = mint_decimals(&accounts, &mint)?;
                    let decimals = if matches!(plan, LendingPlan::JupBorrow { .. }) {
                        ensure!(
                            native_decimals <= juplend::BORROW_BALANCE_DECIMALS,
                            "JupLend Borrow mint exceeds supported vault precision"
                        );
                        juplend::BORROW_BALANCE_DECIMALS
                    } else {
                        native_decimals
                    };
                    components.push(AssetComponent {
                        symbol: symbol(&mint, registry),
                        trust: trust(&mint, registry, &self.filter),
                        mint,
                        amount: Decimal::from_i128_with_scale(amount.into(), decimals.into()),
                        kind: kind.into(),
                        price_usd: None,
                        price_slot: None,
                        price_source: None,
                        value_usd: None,
                    });
                }
                let mut source_accounts = vec![plan.address().to_owned()];
                source_accounts.extend(
                    deps.iter()
                        .filter(|key| key.as_str() != plan.address())
                        .cloned(),
                );
                if let Some(receipt) = plan.receipt() {
                    source_accounts.extend(accounts.iter().filter_map(|(key, account)| {
                        let info = token_info(account)?;
                        (info["owner"].as_str() == Some(wallet.address.as_str())
                            && info["mint"].as_str() == Some(receipt.as_str()))
                        .then(|| key.clone())
                    }));
                }
                let receipt_details = if let LendingPlan::JupEarn { receipt, .. } = plan {
                    let shares = Decimal::from_i128_with_scale(
                        receipt_amount(&accounts, &wallet.address, receipt)?.into(),
                        mint_decimals(&accounts, receipt)?.into(),
                    );
                    format!(
                        "\nReceipt {} · exact shares {} · converted once to underlying",
                        receipt,
                        shares.normalize()
                    )
                } else {
                    String::new()
                };
                let position = Position {
                    id: plan.address().into(),
                    name,
                    mint: None,
                    amount: None,
                    accounts: source_accounts,
                    components,
                    reserved_amount: None,
                    valuation_error: error.clone(),
                    assets_usd: None,
                    debt_usd: None,
                    net_usd: None,
                    price_usd: None,
                    price_slot: None,
                    price_source: None,
                    details: format!(
                        "Account {} · snapshot clock {} · interest projections and published venue indices{receipt_details}",
                        plan.address(),
                        now
                    ),
                    ignored,
                    trust: None,
                    ltv: None,
                    liquidation_ltv: threshold,
                };
                let source=sources.entry((wallet.address.clone(),protocol.into())).or_insert_with(||SourceSnapshot {chain:"solana".into(),wallet:wallet.address.clone(),label:wallet.label.clone(),source:protocol.into(),cursor:slot,state_cursor:observed.shared(),fetched_at:Timestamp::now(),positions:vec![],notices:vec![],freshness:format!("On-chain lending state {} · clock {now} · Jupiter reference prices fetched separately", observed.description())});
                source.positions.push(position);
                source.notices.extend(notices);
                if let Some(error) = error {
                    source.notices.push(error);
                }
            }
        }
        Ok(sources.into_values().collect())
    }
}
