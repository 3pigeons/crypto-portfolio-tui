//! Additional Solana claims, discovered first and valued from the shared final bank.
pub mod jup_staking;
pub mod kamino_liquidity;
pub mod save;
pub mod stake;

use crate::{
    chains::solana::{
        SOL_MINT, Solana, TOKEN_2022_PROGRAM, TOKEN_PROGRAM,
        jupiter::{Registry, trust},
        protocols::{
            lending::{CLOCK, clock_time},
            lp::{
                Accounts,
                accounts::{key_bytes, pda},
                raw_amount, required, token_info,
            },
        },
    },
    model::{AssetComponent, Position, SourceSnapshot},
};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use kamino_liquidity as kliq;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub enum Plan {
    Stake {
        address: String,
    },
    JupStaking {
        address: String,
    },
    SaveObligation {
        address: String,
    },
    SaveReceipt {
        address: String,
        receipt: String,
    },
    KaminoLiquidity {
        address: String,
        receipt: String,
        users: Vec<String>,
    },
}
impl Plan {
    pub fn address(&self) -> &str {
        match self {
            Self::Stake { address }
            | Self::JupStaking { address }
            | Self::SaveObligation { address }
            | Self::SaveReceipt { address, .. }
            | Self::KaminoLiquidity { address, .. } => address,
        }
    }
    pub fn receipt(&self) -> Option<&String> {
        match self {
            Self::SaveReceipt { receipt, .. } | Self::KaminoLiquidity { receipt, .. } => {
                Some(receipt)
            }
            _ => None,
        }
    }
}
pub(crate) fn dependencies(plan: &Plan, accounts: &Accounts) -> Result<BTreeSet<String>> {
    let mut keys = BTreeSet::from([plan.address().into(), CLOCK.into()]);
    match plan {
        Plan::Stake { .. } => {}
        Plan::JupStaking { address } => {
            keys.extend(jup_staking::dependencies(address, accounts)?);
        }
        Plan::SaveReceipt { address, receipt } => {
            keys.insert(receipt.clone());
            if accounts.get(address).is_some_and(|a| !a.is_null()) {
                keys.insert(save::bytes(accounts, address, 619)?.key(42)?);
            }
        }
        Plan::SaveObligation { address } => {
            let p = save::Obligation::read(accounts, address)?;
            for reserve in p
                .deposits
                .iter()
                .map(|v| &v.0)
                .chain(p.borrows.iter().map(|v| &v.0))
            {
                keys.insert(reserve.clone());
                if accounts.get(reserve).is_some_and(|v| !v.is_null()) {
                    keys.insert(save::bytes(accounts, reserve, 619)?.key(42)?);
                }
            }
        }
        Plan::KaminoLiquidity {
            address,
            receipt,
            users,
        } => {
            keys.insert(receipt.clone());
            if accounts.get(address).is_some_and(|a| !a.is_null()) {
                keys.extend(kliq::dependencies(address, accounts)?);
            }
            for user in users {
                keys.insert(user.clone());
                if accounts.get(user).is_some_and(|v| !v.is_null()) {
                    keys.insert(kliq::farm_user(accounts, user)?.key(16)?);
                }
            }
        }
    }
    Ok(keys)
}

impl Solana {
    /// Complete receipt-dependent positions after the independent owner scans.
    pub(crate) async fn discover_receipt_positions(
        &self,
        accounts: &mut Accounts,
        slot: &mut u64,
        farm_users: &[String],
    ) -> Result<Vec<Plan>> {
        let mut plans = Vec::new();
        let wallet_set = self
            .config
            .wallets
            .iter()
            .map(|w| w.address.as_str())
            .collect::<BTreeSet<_>>();
        let mut held = BTreeSet::new();
        for a in accounts.values() {
            if let Some(i) = token_info(a)
                && i["owner"].as_str().is_some_and(|w| wallet_set.contains(w))
                && raw_amount(i)? > 0
            {
                held.insert(i["mint"].as_str().context("Missing token mint")?.to_owned());
            }
        }
        // Save's directory needs held mints; farm state needs owner-scan
        // results. Neither response depends on the other, so overlap them.
        let minimum = *slot;
        let save_read = async {
            if self.config.lending.save && !held.is_empty() {
                self.save_addresses(&held, minimum).await
            } else {
                Ok((Vec::new(), minimum))
            }
        };
        let farm_read = async {
            let mut farms = BTreeSet::new();
            for address in farm_users {
                let user = kliq::farm_user(accounts, address)?;
                if kliq::farm_principal(&user)? != 0u8.into() {
                    farms.insert(user.key(16)?);
                }
            }
            self.discover_read(&farms, minimum).await
        };
        let ((receipts, save_slot), (farms, farm_slot)) =
            crate::scheduling::parallel(("Save receipts", save_read), ("Kamino farms", farm_read))
                .await?;
        *slot = minimum.max(save_slot).max(farm_slot);
        accounts.extend(farms);
        plans.extend(
            receipts
                .into_iter()
                .map(|(address, receipt)| Plan::SaveReceipt { address, receipt }),
        );
        if self.config.liquidity.enabled && self.config.liquidity.kamino {
            let mut users_by_mint = BTreeMap::<String, Vec<String>>::new();
            let mut farm_receipts = BTreeSet::new();
            for u in farm_users {
                let user = kliq::farm_user(accounts, u)?;
                if kliq::farm_principal(&user)? == 0u8.into() {
                    continue;
                }
                let farm = kliq::farm(accounts, &user.key(16)?)?;
                let mint = farm.key(72)?;
                farm_receipts.insert(mint.clone());
                users_by_mint.entry(mint).or_default().push(u.clone());
            }
            let mut candidates = BTreeSet::new();
            for mint in held {
                let authority = pda(kliq::PROGRAM, &[b"authority", &key_bytes(&mint)?])?;
                if accounts.get(&mint).is_some_and(|a| {
                    a["data"]["parsed"]["info"]["mintAuthority"].as_str() == Some(&authority)
                }) {
                    candidates.insert(mint);
                }
            }
            candidates.extend(farm_receipts);
            let (strategies, at) = self.strategy_addresses(&candidates, *slot).await?;
            *slot = (*slot).max(at);
            for (address, receipt) in strategies {
                plans.push(Plan::KaminoLiquidity {
                    address,
                    users: users_by_mint.remove(&receipt).unwrap_or_default(),
                    receipt,
                });
            }
        }
        Ok(plans)
    }

    pub fn parse_positions_snapshot(
        &self,
        keys: &[String],
        result: &Value,
        minimum_slot: u64,
        plans: &[Plan],
        registry: Option<&Registry>,
    ) -> Result<Vec<SourceSnapshot>> {
        let observed = crate::chains::solana::snapshot::Slots::parse(result)?;
        let slot = observed.last;
        let values = result["value"]
            .as_array()
            .context("Invalid position snapshot")?;
        ensure!(
            observed.first >= minimum_slot && values.len() == keys.len(),
            "Incomplete/regressed position snapshot"
        );
        if plans.is_empty() {
            return Ok(Vec::new());
        }
        let accounts: Accounts = keys.iter().cloned().zip(values.iter().cloned()).collect();
        let now = clock_time(&accounts, observed)?;
        let mut sources = BTreeMap::<(String, String), SourceSnapshot>::new();
        let mut seen = BTreeSet::new();
        for plan in plans {
            ensure!(
                seen.insert((plan.address(), plan.receipt())),
                "Duplicate position plan"
            );
            if accounts
                .get(plan.address())
                .context("Position absent from final inventory")?
                .is_null()
            {
                continue;
            }
            let deps = dependencies(plan, &accounts)?;
            for key in &deps {
                required(&accounts, key)?;
            }
            for wallet in &self.config.wallets {
                let mut notices = Vec::new();
                let mut legs = Vec::<(String, u64, &str)>::new();
                let mut valuation_error = None;
                let (protocol, name, details) = match plan {
                    Plan::Stake { address } => {
                        let s = stake::Stake::read(&accounts, address)?;
                        if s.owner != wallet.address {
                            continue;
                        }
                        legs.push((SOL_MINT.into(), s.lamports, "principal"));
                        ("Native stake", "SOL stake".into(), s.details)
                    }
                    Plan::JupStaking { address } => {
                        let claim = jup_staking::StakingClaim::read(&accounts, address, now)?;
                        if claim.owner != wallet.address
                            || (claim.amount == 0 && claim.partial == 0)
                        {
                            continue;
                        }
                        legs.push((jup_staking::JUP_MINT.into(), claim.amount, claim.kind));
                        legs.push((
                            jup_staking::JUP_MINT.into(),
                            claim.partial,
                            "pending withdrawal",
                        ));
                        (
                            "Jupiter Staking",
                            "JUP governance stake".into(),
                            claim.details,
                        )
                    }
                    Plan::SaveReceipt { address, receipt } => {
                        let held = receipt_balance(&accounts, &wallet.address, receipt)?;
                        if held == 0 {
                            continue;
                        }
                        let r = save::Reserve::read(&accounts, address, slot)?;
                        ensure!(
                            r.receipt == *receipt,
                            "Save receipt mint changed during discovery"
                        );
                        check_decimals(&accounts, &r)?;
                        legs.push((r.mint.clone(), r.collateral(held)?, "collateral"));
                        (
                            "Save",
                            format!("Unpledged deposit {}", symbol(&r.mint, registry)),
                            format!(
                                "Reserve {address} · receipt {receipt} · interest projected to slot {slot}"
                            ),
                        )
                    }
                    Plan::SaveObligation { address } => {
                        let obligation = save::Obligation::read(&accounts, address)?;
                        if obligation.owner != wallet.address {
                            continue;
                        }
                        for (key, shares) in &obligation.deposits {
                            let r = save::Reserve::read(&accounts, key, slot)?;
                            ensure!(
                                r.market == obligation.market,
                                "Save collateral market mismatch"
                            );
                            check_decimals(&accounts, &r)?;
                            legs.push((r.mint.clone(), r.collateral(*shares)?, "collateral"));
                        }
                        for (key, index, amount) in &obligation.borrows {
                            let r = save::Reserve::read(&accounts, key, slot)?;
                            ensure!(r.market == obligation.market, "Save borrow market mismatch");
                            check_decimals(&accounts, &r)?;
                            legs.push((r.mint.clone(), r.debt(*index, *amount)?, "debt"));
                        }
                        (
                            "Save",
                            "Lending / borrowing".into(),
                            format!(
                                "Obligation {address} · market {} · all reserves accrued to slot {slot}; oracle risk weights are not used for reference-price LTV",
                                obligation.market
                            ),
                        )
                    }
                    Plan::KaminoLiquidity {
                        address,
                        receipt,
                        users,
                    } => {
                        let shares =
                            match kliq::shares(&accounts, address, users, &wallet.address, receipt)
                            {
                                Ok(shares) => Some(shares),
                                Err(error) if error.is::<kliq::UnsupportedFarmConversion>() => {
                                    valuation_error = Some(error.to_string());
                                    None
                                }
                                Err(error) => return Err(error),
                            };
                        if shares == Some(0) {
                            continue;
                        }
                        // A zero-share calculation validates custody, supply and
                        // DEX dependencies even when farm conversion is unknown.
                        // Its zero outputs never enter the unknown position.
                        let kliq::VaultHoldings {
                            mints,
                            principal,
                            fees,
                            notices: warnings,
                        } = kliq::quantities(&accounts, address, receipt, shares.unwrap_or(0))?;
                        notices.extend(warnings);
                        if shares.is_some() {
                            for i in 0..2 {
                                legs.push((mints[i].clone(), principal[i], "principal"));
                                legs.push((mints[i].clone(), fees[i], "fees"));
                            }
                        }
                        if !users.is_empty() && shares.is_some() {
                            notices.push("Kamino farm principal includes active, warming-up, and pending-withdrawal shares; separate farm rewards are excluded".into());
                        }
                        let share_details = shares.map(|shares| format!("owned raw shares {shares}; recorded idle inventory plus current DEX principal and trading fees net of performance fees"))
                            .unwrap_or_else(|| "owned shares and underlying claims unknown; custody and vault dependencies validated, but farm conversion is unsupported".into());
                        if let Some(error) = &valuation_error {
                            notices.push(error.clone());
                        }
                        (
                            "Kamino Liquidity",
                            format!(
                                "{}/{} vault",
                                symbol(&mints[0], registry),
                                symbol(&mints[1], registry)
                            ),
                            format!("Strategy {address} · receipt {receipt} · {share_details}"),
                        )
                    }
                };
                let mut components = Vec::new();
                for (mint, amount, kind) in legs.into_iter().filter(|(_, amount, _)| *amount > 0) {
                    let decimals = if mint == SOL_MINT {
                        9
                    } else {
                        mint_decimals(&accounts, &mint)?
                    };
                    components.push(AssetComponent {
                        symbol: symbol(&mint, registry),
                        trust: trust(&mint, registry, &self.filter),
                        mint,
                        amount: Decimal::from_i128_with_scale(amount.into(), decimals),
                        kind: kind.into(),
                        price_usd: None,
                        price_slot: None,
                        price_source: None,
                        value_usd: None,
                    });
                }
                let ignored = plan
                    .receipt()
                    .is_some_and(|m| self.filter.ignore.contains(m));
                let mut provenance = vec![plan.address().into()];
                provenance.extend(
                    deps.iter()
                        .filter(|k| k.as_str() != plan.address())
                        .cloned(),
                );
                if let Some(receipt) = plan.receipt() {
                    provenance.extend(accounts.iter().filter_map(|(key, a)| {
                        let i = token_info(a)?;
                        (i["owner"].as_str() == Some(&wallet.address)
                            && i["mint"].as_str() == Some(receipt))
                        .then(|| key.clone())
                    }));
                }
                let source = sources.entry((wallet.address.clone(), protocol.into()))
                    .or_insert_with(|| SourceSnapshot {
                        chain: "solana".into(),
                        wallet: wallet.address.clone(),
                        label: wallet.label.clone(),
                        source: protocol.into(),
                        cursor: slot,
                        state_cursor: observed.shared(),
                        fetched_at: Timestamp::now(),
                        positions: Vec::new(),
                        notices: Vec::new(),
                        freshness: format!("On-chain state {} · clock {now} · Jupiter reference prices fetched separately", observed.description()),
                    });
                source.positions.push(Position {
                    id: if let Plan::SaveReceipt { .. } = plan {
                        format!("{}/receipt", plan.address())
                    } else {
                        plan.address().into()
                    },
                    name,
                    mint: None,
                    amount: None,
                    accounts: provenance,
                    reserved_amount: None,
                    components,
                    valuation_error,
                    assets_usd: None,
                    debt_usd: None,
                    net_usd: None,
                    price_usd: None,
                    price_slot: None,
                    price_source: None,
                    details,
                    ignored,
                    trust: None,
                    ltv: None,
                    liquidation_ltv: None,
                });
                source.notices.extend(notices);
            }
        }
        Ok(sources.into_values().collect())
    }
}
fn receipt_balance(accounts: &Accounts, wallet: &str, mint: &str) -> Result<u64> {
    accounts
        .values()
        .filter_map(token_info)
        .filter(|i| i["owner"].as_str() == Some(wallet) && i["mint"].as_str() == Some(mint))
        .try_fold(0u64, |sum, i| {
            sum.checked_add(raw_amount(i)?)
                .context("Receipt amount overflow")
        })
}
fn mint_decimals(accounts: &Accounts, mint: &str) -> Result<u32> {
    let a = required(accounts, mint)?;
    ensure!(
        [TOKEN_PROGRAM, TOKEN_2022_PROGRAM].contains(&a["owner"].as_str().unwrap_or(""))
            && a["data"]["parsed"]["type"].as_str() == Some("mint"),
        "Position underlying is not a parsed token mint"
    );
    let d = a["data"]["parsed"]["info"]["decimals"]
        .as_u64()
        .context("Missing mint decimals")?;
    ensure!(d <= 28, "Unsupported position precision");
    Ok(d as u32)
}
fn check_decimals(accounts: &Accounts, r: &save::Reserve) -> Result<()> {
    ensure!(
        mint_decimals(accounts, &r.mint)? == r.decimals as u32,
        "Save reserve underlying decimals mismatch"
    );
    Ok(())
}
fn symbol(mint: &str, registry: Option<&Registry>) -> String {
    if mint == SOL_MINT {
        "SOL".into()
    } else {
        registry
            .and_then(|r| r.tokens.get(mint))
            .map(|t| t.symbol.clone())
            .unwrap_or_else(|| format!("{}…", &mint[..4]))
    }
}
