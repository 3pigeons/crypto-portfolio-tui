//! Scope committed samples and prepare allocation/legend data for rendering.
use crate::model::{AssetSeries, HistorySample, Portfolio};
use ratatui::layout::Rect;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

use super::{OTHERS_COLOR, OTHERS_NEGATIVE, OTHERS_POSITIVE};
#[derive(Clone, Copy, Default)]
pub struct HistoryScope<'a> {
    pub chain: Option<&'a str>,
    pub wallet: Option<&'a str>,
}

impl HistoryScope<'_> {
    pub(super) fn sample(&self, raw: &HistorySample) -> HistorySample {
        let mut sample = HistorySample {
            at: raw.at,
            total_usd: raw.total_usd,
            assets: BTreeMap::new(),
            partial: raw.partial,
            wallets: BTreeMap::new(),
        };
        if self.chain.is_none() && self.wallet.is_none() {
            sample.assets = raw.assets.clone();
            return sample;
        }
        sample.partial = false;
        if raw.wallets.is_empty() {
            // Older synthetic fixtures lack wallet contributions. Chain IDs
            // still exist in their asset keys; never invent a wallet split.
            sample.assets = raw
                .assets
                .iter()
                .filter(|(key, _)| {
                    self.wallet.is_none()
                        && self
                            .chain
                            .is_none_or(|chain| key.split('/').next() == Some(chain))
                })
                .map(|(key, value)| (key.clone(), *value))
                .collect();
            sample.partial = raw.partial;
        } else {
            for (identity, wallet) in &raw.wallets {
                let Some((chain, address)) = identity.split_once('/') else {
                    continue;
                };
                if self.chain.is_some_and(|selected| selected != chain)
                    || self.wallet.is_some_and(|selected| selected != address)
                {
                    continue;
                }
                sample.partial |= wallet.partial;
                for (key, value) in &wallet.assets {
                    *sample.assets.entry(key.clone()).or_default() += value;
                }
            }
        }
        sample.total_usd = sample.assets.values().copied().sum();
        sample
    }

    pub(super) fn label(&self) -> String {
        match (self.chain, self.wallet) {
            (Some(chain), Some(wallet)) => {
                format!("{chain}/{}", wallet.chars().take(6).collect::<String>())
            }
            (Some(chain), None) => chain.into(),
            (None, Some(wallet)) => {
                format!("wallet {}", wallet.chars().take(6).collect::<String>())
            }
            (None, None) => "all chains".into(),
        }
    }
}

pub struct LegendAsset {
    pub key: String,
    pub label: String,
    pub color_index: usize,
    pub latest_usd: Decimal,
    pub portfolio_percent: Option<Decimal>,
    pub others_percent: Option<Decimal>,
    pub children: Vec<LegendAsset>,
}

fn percentage(value: Decimal, total: Decimal) -> Option<Decimal> {
    value
        .abs()
        .checked_div(total.abs())?
        .checked_mul(Decimal::from(100))
}

fn legend_asset(
    key: &str,
    value: Decimal,
    total: Decimal,
    series: &BTreeMap<String, AssetSeries>,
) -> LegendAsset {
    LegendAsset {
        key: key.into(),
        label: legend_label(key, series),
        color_index: series[key].color_index,
        latest_usd: value,
        portfolio_percent: percentage(value, total),
        others_percent: None,
        children: Vec::new(),
    }
}

pub(super) fn chart_window(
    portfolio: &Portfolio,
    percent: Decimal,
    plot: Rect,
    scope: HistoryScope<'_>,
) -> (Vec<HistorySample>, BTreeMap<String, AssetSeries>) {
    let samples = columns(plot, portfolio.history.len())
        .iter()
        .map(|(index, _)| group_small_assets(&scope.sample(&portfolio.history[*index]), percent))
        .collect();
    let mut series = portfolio.asset_series.clone();
    for (key, label, color_index) in [
        (OTHERS_POSITIVE, "Others", OTHERS_COLOR),
        (OTHERS_NEGATIVE, "Others (negative)", OTHERS_COLOR - 1),
    ] {
        series.insert(
            key.into(),
            AssetSeries {
                label: label.into(),
                color_index,
            },
        );
    }
    (samples, series)
}

pub(super) fn legend_label(key: &str, series: &BTreeMap<String, AssetSeries>) -> String {
    let label = &series[key].label;
    if series
        .values()
        .filter(|asset| &asset.label == label)
        .count()
        <= 1
    {
        return label.clone();
    }
    let identity = key.rsplit('/').next().unwrap_or(key);
    let chain = key.split('/').next().unwrap_or("");
    format!(
        "{label} {chain}:{}",
        identity.chars().take(4).collect::<String>()
    )
}

/// All nonzero series in the chart window, without the inline legend's size
/// or pixel-resolution limits. Latest USD uses the same grouped history.
pub fn legend_assets(
    portfolio: &Portfolio,
    percent: Decimal,
    panel_width: u16,
) -> Vec<LegendAsset> {
    scoped_legend_assets(portfolio, percent, panel_width, HistoryScope::default())
}

pub fn scoped_legend_assets(
    portfolio: &Portfolio,
    percent: Decimal,
    panel_width: u16,
    scope: HistoryScope<'_>,
) -> Vec<LegendAsset> {
    let inner_width = panel_width.saturating_sub(2);
    let plot_width = inner_width.saturating_sub((inner_width / 3).min(9) + 1);
    let (samples, series) = chart_window(portfolio, percent, Rect::new(0, 0, plot_width, 1), scope);
    let raw_latest = portfolio.history.back().map(|sample| scope.sample(sample));
    let keys: BTreeSet<_> = samples
        .iter()
        .flat_map(|sample| {
            sample
                .assets
                .iter()
                .filter(|(_, value)| !value.is_zero())
                .map(|(key, _)| key)
        })
        .collect();
    let latest = samples.last();
    let total = latest.map(|sample| sample.total_usd).unwrap_or_default();
    let mut assets: Vec<_> = keys
        .into_iter()
        .map(|key| {
            let value = latest
                .and_then(|sample| sample.assets.get(key))
                .copied()
                .unwrap_or_default();
            let mut asset = legend_asset(key, value, total, &series);
            if matches!(key.as_str(), OTHERS_POSITIVE | OTHERS_NEGATIVE) && !value.is_zero() {
                // Compare the raw and grouped copies of this exact refresh.
                // This reuses the chart's membership rules, including its
                // strict threshold and separate positive/negative groups.
                if let (Some(raw), Some(grouped)) = (raw_latest.as_ref(), latest) {
                    asset.children = raw
                        .assets
                        .iter()
                        .filter(|(child, amount)| {
                            !amount.is_zero()
                                && !grouped.assets.contains_key(*child)
                                && amount.is_sign_negative() == value.is_sign_negative()
                        })
                        .map(|(child, amount)| {
                            let mut child = legend_asset(child, *amount, total, &series);
                            child.others_percent = percentage(*amount, value);
                            child
                        })
                        .collect();
                    asset.children.sort_by(|a, b| {
                        b.latest_usd
                            .abs()
                            .cmp(&a.latest_usd.abs())
                            .then_with(|| a.key.cmp(&b.key))
                    });
                }
            }
            asset
        })
        .collect();
    assets.sort_by_key(|asset| asset.color_index);
    assets
}

/// Group only the plotted copy. Raw history and the asset color registry stay intact.
pub(super) fn group_small_assets(sample: &HistorySample, percent: Decimal) -> HistorySample {
    let mut grouped = sample.clone();
    let cutoff = sample.total_usd.abs() / Decimal::from(100) * percent;
    if cutoff <= Decimal::ZERO {
        return grouped;
    }
    let (mut positive, mut negative) = (Decimal::ZERO, Decimal::ZERO);
    grouped.assets.retain(|_, value| {
        if value.abs() >= cutoff || value.is_zero() {
            return true;
        }
        if *value > Decimal::ZERO {
            positive += *value;
        } else {
            negative += *value;
        }
        false
    });
    for (key, value) in [(OTHERS_POSITIVE, positive), (OTHERS_NEGATIVE, negative)] {
        if !value.is_zero() {
            grouped.assets.insert(key.into(), value);
        }
    }
    grouped
}

pub(super) fn columns(plot: Rect, count: usize) -> Vec<(usize, Rect)> {
    if plot.is_empty() {
        return Vec::new();
    }
    let width = if plot.width < 10 {
        1
    } else if plot.width < 20 {
        2
    } else {
        4
    };
    let stride = width + 1;
    let visible = count.min(((plot.width + 1) / stride) as usize);
    (0..visible)
        .map(|i| {
            let x = plot.right() - width - (visible - 1 - i) as u16 * stride;
            (
                count - visible + i,
                Rect::new(x, plot.y, width, plot.height),
            )
        })
        .collect()
}
