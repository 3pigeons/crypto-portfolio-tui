//! Allocate an observation's recorded USD amounts. Never fetch current prices,
//! add gross token receipts to their underlying legs, or hide lending debt.
use super::SavedSnapshot;
use crate::model::{Position, SourceSnapshot};
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub enum Grouping {
    #[default]
    Asset,
    Chain,
    Wallet,
    Protocol,
}
impl Grouping {
    pub fn next(self) -> Self {
        match self {
            Self::Asset => Self::Chain,
            Self::Chain => Self::Wallet,
            Self::Wallet => Self::Protocol,
            Self::Protocol => Self::Asset,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Asset => "asset",
            Self::Chain => "chain",
            Self::Wallet => "wallet",
            Self::Protocol => "protocol",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct AllocationItem {
    pub key: String,
    pub label: String,
    pub identity: String,
    pub assets_usd: Decimal,
    pub debt_usd: Decimal,
}
impl AllocationItem {
    fn add(&mut self, assets: Decimal, debt: Decimal) -> Result<()> {
        self.assets_usd = self
            .assets_usd
            .checked_add(assets)
            .context("Allocation assets overflow")?;
        self.debt_usd = self
            .debt_usd
            .checked_add(debt)
            .context("Allocation debt overflow")?;
        Ok(())
    }
}

pub struct Allocation {
    pub groups: BTreeMap<Grouping, Vec<AllocationItem>>,
    pub assets_usd: Decimal,
    pub debt_usd: Decimal,
    pub net_usd: Decimal,
    pub unpriced_positions: usize,
    pub unresolved_positions: usize,
    pub partial: bool,
}

impl Allocation {
    pub fn from_snapshot(snapshot: &SavedSnapshot) -> Result<Self> {
        let mut groups = BTreeMap::<Grouping, BTreeMap<String, AllocationItem>>::new();
        let mut assets = Decimal::ZERO;
        let mut debt = Decimal::ZERO;
        let mut recorded_net = Decimal::ZERO;
        let mut unpriced = 0;
        let mut unresolved = 0;
        for source in snapshot.sources.values() {
            for position in source.positions.iter().filter(|p| p.accepted()) {
                let Some(net) = position.net_usd else {
                    unpriced += 1;
                    continue;
                };
                recorded_net = recorded_net
                    .checked_add(net)
                    .context("Recorded net worth overflow")?;
                let (gross, liability) = match (position.assets_usd, position.debt_usd) {
                    (Some(a), Some(d)) => {
                        ensure!(
                            a >= Decimal::ZERO
                                && d >= Decimal::ZERO
                                && a.checked_sub(d) == Some(net),
                            "Saved gross assets/debt do not reconcile for {}",
                            position.id
                        );
                        (a, d)
                    }
                    _ => {
                        // Old API/net-only rows cannot disclose gross exposure.
                        // Keep their signed equity, label it, and never invent it.
                        unresolved += 1;
                        (net.max(Decimal::ZERO), (-net).max(Decimal::ZERO))
                    }
                };
                assets = assets
                    .checked_add(gross)
                    .context("Allocation assets overflow")?;
                debt = debt
                    .checked_add(liability)
                    .context("Allocation debt overflow")?;
                for grouping in [Grouping::Chain, Grouping::Wallet, Grouping::Protocol] {
                    let (key, label, identity) = group_identity(grouping, source);
                    add(
                        &mut groups,
                        grouping,
                        key,
                        label,
                        identity,
                        gross,
                        liability,
                    )?;
                }
                let mut component_assets = Decimal::ZERO;
                let mut component_debt = Decimal::ZERO;
                let mut valid_legs = !position.components.is_empty();
                for leg in &position.components {
                    if let Some(value) = leg.value_usd.filter(|v| *v >= Decimal::ZERO) {
                        let sum = if leg.kind == "debt" {
                            &mut component_debt
                        } else {
                            &mut component_assets
                        };
                        *sum = sum
                            .checked_add(value)
                            .context("Component allocation overflow")?;
                    } else {
                        valid_legs = false;
                    }
                }
                if valid_legs && component_assets == gross && component_debt == liability {
                    for leg in &position.components {
                        let value = leg.value_usd.unwrap();
                        add(
                            &mut groups,
                            Grouping::Asset,
                            format!("asset/{}/{}", source.chain, leg.mint),
                            leg.symbol.clone(),
                            format!("{} · {}", source.chain, leg.mint),
                            if leg.kind == "debt" {
                                Decimal::ZERO
                            } else {
                                value
                            },
                            if leg.kind == "debt" {
                                value
                            } else {
                                Decimal::ZERO
                            },
                        )?;
                    }
                } else {
                    let (key, label, identity) = position_identity(source, position);
                    add(
                        &mut groups,
                        Grouping::Asset,
                        key,
                        label,
                        identity,
                        gross,
                        liability,
                    )?;
                }
            }
        }
        let net = assets
            .checked_sub(debt)
            .context("Allocation net worth overflow")?;
        ensure!(
            recorded_net == snapshot.point.net_worth_usd,
            "Saved holdings do not reconcile with the snapshot total"
        );
        // Separately summing gross assets and debt can round at Decimal's
        // 96-bit boundary. Keep the original net value and reject any material
        // difference, rather than revaluing the observation from rounded sums.
        let difference = net
            .checked_sub(recorded_net)
            .context("Allocation reconciliation overflow")?
            .abs();
        ensure!(
            difference <= Decimal::new(1, 8),
            "Gross allocation does not reconcile with saved net worth"
        );
        Ok(Self {
            groups: groups
                .into_iter()
                .map(|(group, items)| {
                    let mut items: Vec<_> = items
                        .into_values()
                        .filter(|i| i.assets_usd != Decimal::ZERO || i.debt_usd != Decimal::ZERO)
                        .collect();
                    sort_items(&mut items);
                    (group, items)
                })
                .collect(),
            assets_usd: assets,
            debt_usd: debt,
            net_usd: recorded_net,
            unpriced_positions: unpriced,
            unresolved_positions: unresolved,
            partial: snapshot.point.partial || unpriced > 0 || unresolved > 0,
        })
    }

    pub fn grouped(&self, grouping: Grouping, threshold: Decimal) -> Result<Vec<AllocationRow>> {
        let mut rows = Vec::new();
        let mut children = Vec::new();
        for item in self.groups.get(&grouping).into_iter().flatten() {
            let small_assets = below(item.assets_usd, self.assets_usd, threshold);
            let small_debt = below(item.debt_usd, self.debt_usd, threshold);
            if threshold > Decimal::ZERO && small_assets && small_debt {
                children.push(item.clone());
            } else {
                rows.push(AllocationRow {
                    item: item.clone(),
                    children: Vec::new(),
                });
            }
        }
        if !children.is_empty() {
            let mut item = AllocationItem {
                key: format!("others/{}", grouping.name()),
                label: "Others".into(),
                identity: format!(
                    "{} groups below {threshold}% of both priced assets and debt",
                    children.len()
                ),
                ..Default::default()
            };
            for child in &children {
                item.add(child.assets_usd, child.debt_usd)?;
            }
            rows.push(AllocationRow { item, children });
        }
        Ok(rows)
    }
}

pub struct AllocationRow {
    pub item: AllocationItem,
    pub children: Vec<AllocationItem>,
}
fn below(value: Decimal, total: Decimal, threshold: Decimal) -> bool {
    value == Decimal::ZERO
        || (total > Decimal::ZERO
            && value
                .checked_div(total)
                .and_then(|v| v.checked_mul(Decimal::ONE_HUNDRED))
                .is_some_and(|p| p < threshold))
}
fn sort_items(items: &mut [AllocationItem]) {
    items.sort_by(|a, b| {
        b.assets_usd
            .cmp(&a.assets_usd)
            .then_with(|| b.debt_usd.cmp(&a.debt_usd))
            .then_with(|| a.key.cmp(&b.key))
    });
}
fn add(
    groups: &mut BTreeMap<Grouping, BTreeMap<String, AllocationItem>>,
    group: Grouping,
    key: String,
    label: String,
    identity: String,
    assets: Decimal,
    debt: Decimal,
) -> Result<()> {
    groups
        .entry(group)
        .or_default()
        .entry(key.clone())
        .or_insert(AllocationItem {
            key,
            label,
            identity,
            ..Default::default()
        })
        .add(assets, debt)
}
fn group_identity(group: Grouping, source: &SourceSnapshot) -> (String, String, String) {
    match group {
        Grouping::Chain => (
            format!("chain/{}", source.chain),
            source.chain.clone(),
            source.chain.clone(),
        ),
        Grouping::Wallet => (
            format!("wallet/{}/{}", source.chain, source.wallet),
            format!("{} / {}", source.chain, source.label),
            format!("{} · {}", source.chain, source.wallet),
        ),
        Grouping::Protocol => {
            let protocol = if source.is_wallet() {
                "Wallet"
            } else {
                &source.source
            };
            (
                format!("protocol/{protocol}"),
                protocol.into(),
                format!("{protocol} · all chains and wallets"),
            )
        }
        Grouping::Asset => unreachable!("Asset grouping uses token/claim identities"),
    }
}
fn position_identity(source: &SourceSnapshot, position: &Position) -> (String, String, String) {
    match &position.mint {
        Some(mint) => (
            format!("asset/{}/{mint}", source.chain),
            position.name.clone(),
            format!("{} · {mint}", source.chain),
        ),
        None => (
            format!("claim/{}/{}/{}", source.chain, source.source, position.id),
            format!("{}/{}", source.source, position.name),
            format!("{} · {} · {}", source.chain, source.source, position.id),
        ),
    }
}
