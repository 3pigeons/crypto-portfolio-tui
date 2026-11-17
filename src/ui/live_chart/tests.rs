use super::{data::*, render::*};
use crate::model::{AssetSeries, HistorySample, Portfolio};
use ratatui::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

use super::*;
use jiff::Timestamp;
use rust_decimal::{Decimal, prelude::ToPrimitive};

fn series() -> BTreeMap<String, AssetSeries> {
    BTreeMap::from([
        (
            "a".into(),
            AssetSeries {
                label: "A".into(),
                color_index: 0,
            },
        ),
        (
            "b".into(),
            AssetSeries {
                label: "B".into(),
                color_index: 1,
            },
        ),
    ])
}

fn sample(a: i64, b: i64) -> HistorySample {
    HistorySample {
        at: Timestamp::now(),
        total_usd: Decimal::from(a + b),
        assets: BTreeMap::from([("a".into(), a.into()), ("b".into(), b.into())]),
        partial: false,
        wallets: Default::default(),
    }
}

#[test]
fn complete_legend_preserves_others_values_colors_and_all_untruncated_names() {
    let mut portfolio = Portfolio::default();
    let mut sample = sample(0, 0);
    sample.assets.clear();
    for index in 0..16 {
        let key = format!("solana/token/asset-{index:02}");
        portfolio.asset_series.insert(
            key.clone(),
            AssetSeries {
                label: format!("Full descriptive asset name {index:02}"),
                color_index: index,
            },
        );
        sample.assets.insert(
            key,
            if index < 14 {
                Decimal::from(100)
            } else if index == 14 {
                Decimal::ONE
            } else {
                -Decimal::ONE
            },
        );
    }
    sample.total_usd = sample.assets.values().sum();
    portfolio
        .history
        .push_back(std::sync::Arc::new(sample.clone()));
    let assets = legend_assets(&portfolio, Decimal::ONE, 60);
    assert_eq!(assets.len(), 16); // Fourteen material assets, positive and negative Others.
    assert_eq!(
        assets.iter().map(|asset| asset.latest_usd).sum::<Decimal>(),
        sample.total_usd
    );
    for (index, asset) in assets.iter().take(14).enumerate() {
        assert_eq!(
            asset.label,
            format!("Full descriptive asset name {index:02}")
        );
        assert_eq!(asset.color_index, index);
    }
    assert!(assets.iter().any(|asset| asset.label == "Others"
        && asset.latest_usd == Decimal::ONE
        && asset.color_index == OTHERS_COLOR));
    assert!(assets.iter().any(|asset| asset.label == "Others (negative)"
        && asset.latest_usd == -Decimal::ONE
        && asset.color_index == OTHERS_COLOR - 1));
    assert_eq!(portfolio.history[0].assets, sample.assets);
}

#[test]
fn complete_legend_includes_historical_series_only_while_their_bars_are_visible() {
    let mut portfolio = Portfolio::default();
    for index in 0..30 {
        let key = format!("asset-{index:02}");
        portfolio.asset_series.insert(
            key.clone(),
            AssetSeries {
                label: key.clone(),
                color_index: index,
            },
        );
        let mut sample = sample(0, 0);
        sample.assets = BTreeMap::from([(key, Decimal::from(100))]);
        sample.total_usd = Decimal::from(100);
        portfolio.history.push_back(std::sync::Arc::new(sample));
    }
    // A 32-column panel has a 20-column plot: four visible bars.
    let assets = legend_assets(&portfolio, Decimal::ONE, 32);
    assert_eq!(
        assets
            .iter()
            .map(|asset| asset.label.as_str())
            .collect::<Vec<_>>(),
        ["asset-26", "asset-27", "asset-28", "asset-29"]
    );
    assert!(assets[..3].iter().all(|asset| asset.latest_usd.is_zero()));
    assert_eq!(assets[3].latest_usd, Decimal::from(100));
}

fn others_fixture() -> Portfolio {
    let mut portfolio = Portfolio::default();
    let mut sample = sample(0, 0);
    sample.assets.clear();
    for (index, (key, value)) in [
        ("major", 9850),
        ("boundary", 100),
        ("small80", 80),
        ("small50", 50),
        ("small10", 10),
        ("debt60", -60),
        ("debt30", -30),
    ]
    .into_iter()
    .enumerate()
    {
        portfolio.asset_series.insert(
            key.into(),
            AssetSeries {
                label: key.into(),
                color_index: index,
            },
        );
        sample.assets.insert(key.into(), Decimal::from(value));
    }
    sample.total_usd = sample.assets.values().sum();
    let mut older = sample.clone();
    older.assets.insert("small80".into(), Decimal::from(5000));
    older.total_usd = older.assets.values().sum();
    portfolio.history.push_back(std::sync::Arc::new(older));
    portfolio.history.push_back(std::sync::Arc::new(sample));
    portfolio
}

#[test]
fn others_breakdown_uses_the_latest_bar_and_preserves_threshold_sign_and_totals() {
    let portfolio = others_fixture();
    let original = portfolio.history.back().unwrap().assets.clone();
    let assets = legend_assets(&portfolio, Decimal::ONE, 60);
    let positive = assets
        .iter()
        .find(|asset| asset.key == OTHERS_POSITIVE)
        .unwrap();
    let negative = assets
        .iter()
        .find(|asset| asset.key == OTHERS_NEGATIVE)
        .unwrap();
    assert_eq!(positive.latest_usd, Decimal::from(140));
    assert_eq!(negative.latest_usd, Decimal::from(-90));
    assert_eq!(positive.portfolio_percent, Some(Decimal::new(14, 1)));
    for (parent, expected) in [(positive, vec![80, 50, 10]), (negative, vec![-60, -30])] {
        assert_eq!(
            parent
                .children
                .iter()
                .map(|child| child.latest_usd)
                .collect::<Vec<_>>(),
            expected.into_iter().map(Decimal::from).collect::<Vec<_>>()
        );
        assert_eq!(
            parent
                .children
                .iter()
                .map(|child| child.latest_usd)
                .sum::<Decimal>(),
            parent.latest_usd
        );
        assert_eq!(
            parent
                .children
                .iter()
                .map(|child| child.others_percent.unwrap())
                .sum::<Decimal>()
                .round_dp(12),
            Decimal::from(100)
        );
        for child in &parent.children {
            assert_eq!(
                child.color_index,
                portfolio.asset_series[&child.key].color_index
            );
            assert!(child.children.is_empty());
        }
    }
    assert_eq!(
        positive.children[0].portfolio_percent,
        Some(Decimal::new(8, 1))
    );
    assert_eq!(
        positive.children[0].others_percent.unwrap().round_dp(2),
        Decimal::new(5714, 2)
    );
    assert!(
        assets
            .iter()
            .any(|asset| asset.key == "boundary" && asset.latest_usd == Decimal::from(100))
    );
    // A former material asset can occur both as a historical root and
    // as a child of the current Others group, without double valuation.
    assert!(
        assets
            .iter()
            .any(|asset| asset.key == "small80" && asset.latest_usd.is_zero())
    );
    assert_eq!(
        assets.iter().map(|asset| asset.latest_usd).sum::<Decimal>(),
        Decimal::from(10000)
    );
    assert_eq!(portfolio.history.back().unwrap().assets, original);
}

#[test]
fn others_breakdown_does_not_reuse_old_members_or_group_zero_net_worth() {
    let mut portfolio = others_fixture();
    let mut latest = portfolio.history.back().unwrap().as_ref().clone();
    for (key, value) in &mut latest.assets {
        *value = if key == "major" {
            Decimal::from(10000)
        } else {
            Decimal::ZERO
        };
    }
    latest.total_usd = Decimal::from(10000);
    portfolio
        .history
        .push_back(std::sync::Arc::new(latest.clone()));
    let assets = legend_assets(&portfolio, Decimal::ONE, 60);
    for parent in assets
        .iter()
        .filter(|asset| matches!(asset.key.as_str(), OTHERS_POSITIVE | OTHERS_NEGATIVE))
    {
        assert!(parent.latest_usd.is_zero());
        assert!(parent.children.is_empty());
    }
    let ungrouped = legend_assets(&portfolio, Decimal::ZERO, 60);
    assert!(ungrouped.iter().all(|asset| asset.children.is_empty()
        && !matches!(asset.key.as_str(), OTHERS_POSITIVE | OTHERS_NEGATIVE)));
    latest.assets = BTreeMap::from([
        ("major".into(), Decimal::from(100)),
        ("debt60".into(), Decimal::from(-100)),
    ]);
    latest.total_usd = Decimal::ZERO;
    portfolio.history.clear();
    portfolio.history.push_back(std::sync::Arc::new(latest));
    let zero_net = legend_assets(&portfolio, Decimal::ONE, 60);
    assert_eq!(zero_net.len(), 2);
    assert!(
        zero_net
            .iter()
            .all(|asset| asset.children.is_empty() && asset.portfolio_percent.is_none())
    );
}

#[test]
fn columns_scroll_left_one_step_and_newest_stays_at_the_right_edge() {
    let area = Rect::new(5, 2, 30, 10);
    let first = columns(area, 1);
    assert_eq!(first[0].1.right(), area.right());
    let next = columns(area, 2);
    assert_eq!(next[1].1, first[0].1);
    assert_eq!(next[0].1.x, first[0].1.x - 5);
    let full = columns(area, 30);
    assert_eq!(full.len(), 6);
    assert_eq!(full.first().unwrap().0, 24);
    assert_eq!(full.last().unwrap().0, 29);
    assert_eq!(full.last().unwrap().1.right(), area.right());
}

#[test]
fn one_usd_scale_preserves_total_heights_and_asset_colors() {
    let small = sample(50, 50);
    let large = sample(100, 100);
    let scale = bounds([&small, &large].into_iter());
    assert_eq!(scale, [0.0, 200.0]);
    let area = Rect::new(0, 0, 2, 8);
    let mut a = Buffer::empty(area);
    let mut b = Buffer::empty(area);
    render_bar(&mut a, area, &small, &series(), scale);
    render_bar(&mut b, area, &large, &series(), scale);
    let painted = |buf: &Buffer| buf.content.iter().filter(|c| c.symbol() != " ").count();
    assert_eq!(painted(&a), 8);
    assert_eq!(painted(&b), 16);
    assert_eq!(a[(0, 7)].fg, asset_color(0));
    assert_eq!(b[(0, 7)].fg, asset_color(0));
    assert_eq!(a[(0, 4)].fg, asset_color(1));
    assert_eq!(b[(0, 0)].fg, asset_color(1));
}

#[test]
fn negative_equity_is_drawn_below_zero_and_tiny_or_zero_portfolios_are_valid() {
    let signed = sample(100, -50);
    let scale = bounds([&signed].into_iter());
    assert_eq!(scale, [-50.0, 100.0]);
    let area = Rect::new(0, 0, 2, 6);
    let mut buf = Buffer::empty(area);
    render_bar(&mut buf, area, &signed, &series(), scale);
    assert_eq!(buf[(0, 0)].fg, asset_color(0));
    assert_eq!(buf[(0, 5)].fg, asset_color(1));
    assert_eq!(bounds([&sample(0, 0)].into_iter()), [0.0, 1.0]);
    let mut tiny = sample(0, 0);
    tiny.assets.insert("a".into(), Decimal::new(1, 3));
    assert_eq!(bounds([&tiny].into_iter()), [0.0, 0.001]);
    assert_ne!(dollars(0.001), "$0.00");
}

#[test]
fn palette_extends_without_reusing_the_first_colors() {
    let colors: std::collections::HashSet<_> = (0..256).map(asset_color).collect();
    assert_eq!(colors.len(), 256);
}

#[test]
fn all_five_holdings_from_the_report_remain_visible_as_prices_move() {
    let amounts = [11692.37, 0.01, 551.33, 0.02, 408.93, 416.22, 446.51];
    let labels = ["SOL", "USDT", "SPCX", "SPCXx", "GOOGLx", "TSLAx", "PUMP"];
    let series: BTreeMap<_, _> = labels
        .iter()
        .enumerate()
        .map(|(i, label)| {
            (
                format!("asset-{i}"),
                AssetSeries {
                    label: (*label).into(),
                    color_index: i,
                },
            )
        })
        .collect();
    let area = Rect::new(0, 0, 4, 14);
    let expected = BTreeSet::from([0, 2, 4, 5, 6]);
    // Use even the previous, overly tall $20k axis to reproduce the bug.
    for offset in -10..=10 {
        let assets: BTreeMap<_, _> = amounts
            .iter()
            .enumerate()
            .map(|(i, usd)| {
                let value = usd * (1.0 + offset as f64 * 0.001);
                (
                    format!("asset-{i}"),
                    Decimal::from_f64_retain(value).unwrap(),
                )
            })
            .collect();
        let sample = HistorySample {
            at: Timestamp::now(),
            total_usd: assets.values().copied().sum(),
            assets,
            partial: true,
            wallets: Default::default(),
        };
        let mut buffer = Buffer::empty(area);
        let painted = render_bar(&mut buffer, area, &sample, &series, [0.0, 20000.0]);
        assert!(
            expected.is_subset(&painted),
            "Missing a holding at price offset {offset}: {painted:?}"
        );
        for index in &expected {
            let color = asset_color(*index);
            assert!(
                buffer
                    .content
                    .iter()
                    .any(|cell| cell.fg == color || cell.bg == color),
                "Asset {index} has no visible color"
            );
        }
        for y in area.y..area.bottom() {
            for x in area.x + 1..area.right() {
                assert_eq!(
                    buffer[(x, y)],
                    buffer[(area.x, y)],
                    "Segment edge staggered at row {y}"
                );
            }
        }
        let raster = raster(area, &sample, &series, [0.0, 20000.0]);
        let filled = raster.iter().filter(|pixel| pixel.is_some()).count() as f64;
        let ideal = sample.total_usd.to_f64().unwrap() / 20000.0 * raster.len() as f64;
        assert!((filled - ideal).abs() <= 0.5 + 1e-8); // Visibility must not inflate the total.
    }
    assert_eq!(nice_bound(13515.39), 14000.0);
}

#[test]
fn six_asset_snapshot_uses_straight_full_width_bands_at_every_bar_width() {
    let values = [12137.77, 185.68, 549.62, 409.37, 399.26, 266.36];
    let series: BTreeMap<_, _> = values
        .iter()
        .enumerate()
        .map(|(i, _)| {
            (
                i.to_string(),
                AssetSeries {
                    label: i.to_string(),
                    color_index: i,
                },
            )
        })
        .collect();
    let assets: BTreeMap<_, _> = values
        .iter()
        .enumerate()
        .map(|(i, v)| (i.to_string(), Decimal::from_f64_retain(*v).unwrap()))
        .collect();
    let sample = HistorySample {
        at: Timestamp::now(),
        total_usd: assets.values().copied().sum(),
        assets,
        partial: true,
        wallets: Default::default(),
    };
    let expected = BTreeSet::from([0, 1, 2, 3, 4, 5]);
    for width in [1, 2, 4, 8] {
        let area = Rect::new(2, 3, width, 14);
        let mut buf = Buffer::empty(area);
        let painted = render_bar(&mut buf, area, &sample, &series, [0.0, 14000.0]);
        assert_eq!(painted, expected);
        for y in area.y..area.bottom() {
            for x in area.x + 1..area.right() {
                assert_eq!(buf[(x, y)], buf[(area.x, y)]);
            }
        }
        let pixels = raster(area, &sample, &series, [0.0, 14000.0]);
        assert_eq!(pixels.len(), 28); // Width must not change vertical geometry.
        let filled = pixels.iter().filter(|p| p.is_some()).count() as f64;
        assert!((filled - sample.total_usd.to_f64().unwrap() / 14000.0 * 28.0).abs() <= 0.5);
    }
}

#[test]
fn others_groups_strictly_below_threshold_without_changing_totals_or_raw_history() {
    let mut raw = sample(0, 0);
    raw.assets = BTreeMap::from([
        ("large".into(), Decimal::from(9750)),
        ("boundary".into(), Decimal::from(100)),
        ("small-a".into(), Decimal::from(80)),
        ("small-b".into(), Decimal::from(70)),
    ]);
    raw.total_usd = Decimal::from(10000);
    let grouped = group_small_assets(&raw, Decimal::ONE);
    assert_eq!(grouped.assets[OTHERS_POSITIVE], Decimal::from(150));
    assert_eq!(grouped.assets["boundary"], Decimal::from(100));
    assert!(!grouped.assets.contains_key("small-a"));
    assert!(!grouped.assets.contains_key("small-b"));
    assert_eq!(
        grouped.assets.values().copied().sum::<Decimal>(),
        raw.total_usd
    );
    assert_eq!(bounds([&raw].into_iter()), bounds([&grouped].into_iter()));
    assert_eq!(raw.assets.len(), 4);
    assert_eq!(grouped.total_usd, raw.total_usd);
    assert_eq!(grouped.at, raw.at);
    assert_eq!(grouped.partial, raw.partial);
    assert_eq!(group_small_assets(&raw, Decimal::ZERO).assets, raw.assets);
    assert_eq!(
        group_small_assets(&raw, Decimal::new(5, 1)).assets,
        raw.assets
    );
}

#[test]
fn others_keeps_negative_equity_separate_and_handles_zero_net_worth() {
    let mut raw = sample(10000, -100);
    raw.assets
        .insert("small-positive".into(), Decimal::from(50));
    raw.assets
        .insert("small-negative".into(), Decimal::from(-50));
    let grouped = group_small_assets(&raw, Decimal::ONE);
    assert_eq!(grouped.assets[OTHERS_POSITIVE], Decimal::from(50));
    assert_eq!(grouped.assets[OTHERS_NEGATIVE], Decimal::from(-50));
    assert_eq!(grouped.assets["b"], Decimal::from(-100));
    assert_eq!(bounds([&raw].into_iter()), bounds([&grouped].into_iter()));
    assert_eq!(asset_color(OTHERS_COLOR), asset_color(OTHERS_COLOR - 1));
    raw.total_usd = Decimal::ZERO;
    assert_eq!(group_small_assets(&raw, Decimal::ONE).assets, raw.assets);
}

#[test]
fn band_rounding_preserves_height_and_does_not_promote_dust() {
    let values = [
        (0, 12137.77),
        (1, 185.68),
        (2, 549.62),
        (3, 409.37),
        (4, 399.26),
        (5, 266.36),
        (6, 0.01),
    ];
    let sizes = band_sizes(&values, 28, 28.0 / 14000.0);
    assert_eq!(sizes.iter().sum::<usize>(), 28);
    assert!(sizes[..6].iter().all(|size| *size >= 1));
    assert_eq!(sizes[6], 0);
    let short = band_sizes(&values, 3, 3.0 / 14000.0);
    assert_eq!(short.iter().sum::<usize>(), 3);
    assert_eq!(short[6], 0);
    let tiny_others = band_sizes(&[(0, 9999.99), (OTHERS_COLOR, 0.01)], 28, 28.0 / 10000.0);
    assert_eq!(tiny_others, vec![27, 1]);
}
