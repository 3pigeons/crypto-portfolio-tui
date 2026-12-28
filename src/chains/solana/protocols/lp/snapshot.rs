//! Decode owned LP principal, fees and rewards from the final account reads.
use super::accounts::{Bytes, Pool, PositionKind, PositionState};
use super::dependencies;
use crate::{
    chains::solana::{
        Solana, TOKEN_2022_PROGRAM, TOKEN_PROGRAM,
        jupiter::{Registry, trust},
    },
    model::{AssetComponent, Position, SourceSnapshot},
};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::BTreeSet;

use super::{Accounts, DiscoveredPosition, quantities, raw_amount, required, symbol, token_info};
impl Solana {
    /// Called instead of the wallet-only path when liquidity tracking is enabled.
    pub async fn wallets_and_liquidity(
        &self,
        minimum_slot: u64,
        registry: Option<&Registry>,
    ) -> Result<Vec<SourceSnapshot>> {
        let discovery = self.discover_liquidity(minimum_slot).await?;
        let keys: Vec<_> = discovery.keys.into_iter().collect();
        let result = self.account_snapshot(&keys, discovery.slot).await?;
        self.parse_liquidity_snapshot(
            &keys,
            &result,
            discovery.slot,
            &discovery.positions,
            registry,
        )
    }

    pub fn parse_liquidity_snapshot(
        &self,
        keys: &[String],
        result: &Value,
        minimum_slot: u64,
        plans: &[DiscoveredPosition],
        registry: Option<&Registry>,
    ) -> Result<Vec<SourceSnapshot>> {
        let mut sources = self.parse_wallet_snapshot(keys, result, minimum_slot, registry)?;
        // A known receipt represents this protocol claim, including when the
        // position closes between discovery and S. Never price it a second time.
        let receipts: BTreeSet<_> = plans.iter().filter_map(|p| p.receipt.as_ref()).collect();
        for source in &mut sources {
            source
                .positions
                .retain(|p| p.mint.as_ref().is_none_or(|m| !receipts.contains(m)));
        }
        let observed = crate::chains::solana::snapshot::Slots::parse(result)?;
        let slot = observed.last;
        let accounts: Accounts = keys
            .iter()
            .cloned()
            .zip(
                result["value"]
                    .as_array()
                    .context("Invalid LP snapshot")?
                    .iter()
                    .cloned(),
            )
            .collect();
        let mut seen = BTreeSet::new();
        for plan in plans {
            ensure!(
                seen.insert((plan.program.clone(), plan.address.clone())),
                "Duplicate LP position in inventory"
            );
            if accounts
                .get(&plan.address)
                .context("LP position missing from final account inventory")?
                .is_null()
            {
                continue;
            } // Closed at S.
            let position_state = if plan.receipt.is_some() && plan.address == plan.pool {
                None
            } else {
                Some(PositionState::parse(
                    plan.protocol,
                    &plan.program,
                    required(&accounts, &plan.address)?,
                )?)
            };
            if let Some(position) = &position_state {
                ensure!(
                    position.pool == plan.pool,
                    "LP pool changed during discovery; retry refresh"
                );
                if plan.bundle.is_none() {
                    ensure!(
                        position.receipt == plan.receipt,
                        "LP position mint changed during discovery"
                    );
                }
            }
            let pool = Pool::parse(
                plan.protocol,
                &plan.program,
                required(&accounts, &plan.pool)?,
            )?;
            let deps = dependencies(plan, &accounts)?;
            // Discovery values are never substituted when a final dependency is missing.
            for key in &deps {
                required(&accounts, key)?;
            }
            for wallet in &self.config.wallets {
                let mut receipt_accounts = Vec::new();
                let mut shares = 0u64;
                let owned = if let Some(mint) = &plan.receipt {
                    for (key, account) in &accounts {
                        let Some(info) = token_info(account) else {
                            continue;
                        };
                        if info["owner"].as_str() == Some(&wallet.address)
                            && info["mint"].as_str() == Some(mint)
                        {
                            shares = shares
                                .checked_add(raw_amount(info)?)
                                .context("LP receipt balance overflow")?;
                            receipt_accounts.push(key.clone());
                        }
                    }
                    shares > 0
                } else {
                    matches!(&position_state.as_ref().context("Missing LP position")?.kind,
                        PositionKind::Dlmm { owner, .. } if owner == &wallet.address)
                };
                if !owned {
                    continue;
                }
                if plan.address != plan.pool && plan.receipt.is_some() {
                    ensure!(shares == 1, "LP position NFT amount must be exactly one");
                }
                if let Some((bundle, index)) = &plan.bundle {
                    let bundle = Bytes::account(
                        required(&accounts, bundle)?,
                        &plan.program,
                        Some("PositionBundle"),
                    )?;
                    ensure!(
                        bundle.key(8)?
                            == *plan.receipt.as_ref().context("Bundle receipt missing")?,
                        "Bundle mint mismatch"
                    );
                    if bundle.u8(40 + usize::from(*index) / 8)? & (1 << (*index % 8)) == 0 {
                        continue;
                    }
                }
                let (principal, fees, notices) = quantities(
                    plan,
                    &pool,
                    position_state.as_ref(),
                    &accounts,
                    shares,
                    &wallet.address,
                )?;
                let ignored = plan
                    .receipt
                    .as_ref()
                    .is_some_and(|m| self.filter.ignore.contains(m));
                let mut components = Vec::new();
                for (kind, amounts) in [("principal", principal), ("fees", fees)] {
                    for (index, amount) in amounts.into_iter().enumerate().filter(|(_, v)| *v > 0) {
                        let mint = &pool.mints[index];
                        let mint_account = required(&accounts, mint)?;
                        ensure!(
                            [TOKEN_PROGRAM, TOKEN_2022_PROGRAM]
                                .contains(&mint_account["owner"].as_str().unwrap_or("")),
                            "LP underlying is not a token mint"
                        );
                        ensure!(
                            mint_account["data"]["parsed"]["type"].as_str() == Some("mint"),
                            "LP underlying mint not parsed"
                        );
                        let decimals = mint_account["data"]["parsed"]["info"]["decimals"]
                            .as_u64()
                            .context("LP mint decimals missing")?;
                        ensure!(decimals <= 28, "Unsupported LP underlying decimals");
                        components.push(AssetComponent {
                            mint: mint.clone(),
                            symbol: symbol(mint, registry),
                            amount: Decimal::from_i128_with_scale(amount.into(), decimals as u32),
                            kind: kind.into(),
                            trust: trust(mint, registry, &self.filter),
                            price_usd: None,
                            price_slot: None,
                            price_source: None,
                            value_usd: None,
                        });
                    }
                }
                let pair = format!(
                    "{}/{}",
                    symbol(&pool.mints[0], registry),
                    symbol(&pool.mints[1], registry)
                );
                let details = format!("Pool {} · position {}", plan.pool, plan.address);
                let position = Position {
                    id: plan.address.clone(),
                    name: format!("LP {pair}"),
                    mint: None,
                    amount: None,
                    accounts: std::iter::once(plan.address.clone())
                        .chain(deps.iter().filter(|key| **key != plan.address).cloned())
                        .chain(receipt_accounts)
                        .collect(),
                    components,
                    reserved_amount: None,
                    valuation_error: None,
                    assets_usd: None,
                    debt_usd: Some(Decimal::ZERO),
                    net_usd: None,
                    price_usd: None,
                    price_slot: None,
                    price_source: None,
                    details,
                    ignored,
                    trust: None,
                    ltv: None,
                    liquidation_ltv: None,
                };
                let label = plan.protocol.label();
                let index = if let Some(index) = sources
                    .iter()
                    .position(|s| s.wallet == wallet.address && s.source == label)
                {
                    index
                } else {
                    sources.push(SourceSnapshot {
                        chain: "solana".into(),
                        wallet: wallet.address.clone(),
                        label: wallet.label.clone(),
                        source: label.into(),
                        cursor: slot,
                        state_cursor: observed.shared(),
                        fetched_at: Timestamp::now(),
                        positions: vec![],
                        notices: vec![],
                        freshness: format!(
                            "On-chain LP state {} · Jupiter underlying prices fetched separately",
                            observed.description()
                        ),
                    });
                    sources.len() - 1
                };
                sources[index].positions.push(position);
                sources[index].notices.extend(notices);
            }
        }
        Ok(sources)
    }
}
