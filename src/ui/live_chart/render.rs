//! Draw prepared live portfolio samples with one shared USD scale.
use crate::model::{AssetSeries, HistorySample, Portfolio};
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Paragraph, Widget},
};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use std::collections::{BTreeMap, BTreeSet};

use super::{
    OTHERS_COLOR, OTHERS_NEGATIVE, OTHERS_POSITIVE, asset_color,
    data::{HistoryScope, chart_window, columns, legend_label},
};
pub struct StackedHistory<'a> {
    pub portfolio: &'a Portfolio,
    pub others_below_percent: Decimal,
    pub focused: bool,
    pub scope: HistoryScope<'a>,
}

pub(super) fn bounds<'a>(samples: impl Iterator<Item = &'a HistorySample>) -> [f64; 2] {
    let (mut positive, mut negative) = (0.0_f64, 0.0_f64);
    for sample in samples {
        let mut above = 0.0;
        let mut below = 0.0;
        for amount in sample.assets.values().filter_map(ToPrimitive::to_f64) {
            if amount >= 0.0 {
                above += amount;
            } else {
                below -= amount;
            }
        }
        positive = positive.max(above);
        negative = negative.max(below);
    }
    if positive == 0.0 && negative == 0.0 {
        [0.0, 1.0]
    } else {
        [-nice_bound(negative), nice_bound(positive)]
    }
}

pub(super) fn nice_bound(value: f64) -> f64 {
    if value <= 0.0 {
        return 0.0;
    }
    // Round to a nearby tick, rather than wasting a third of the plot by
    // rounding a $13.5k portfolio all the way up to $20k.
    let step = 10.0_f64.powf(value.log10().floor() - 1.0);
    (((value / step) - 1e-10).ceil() * step).max(value)
}

pub(super) fn dollars(value: f64) -> String {
    let sign = if value < 0.0 { "−" } else { "" };
    let v = value.abs();
    let text = if v >= 1e12 {
        format!("{:.1e}", v)
    } else if v >= 1e9 {
        format!("{:.1}B", v / 1e9)
    } else if v >= 1e6 {
        format!("{:.1}M", v / 1e6)
    } else if v >= 1e3 {
        format!("{:.0}k", v / 1e3)
    } else if v >= 1.0 || v == 0.0 {
        format!("{v:.0}")
    } else if v >= 0.01 {
        format!("{v:.2}")
    } else {
        format!("{v:.0e}")
    };
    format!("{sign}${text}")
}

/// Allocate half-row bands while preserving the whole bar's USD height.
/// Material holdings (at least 0.5% of this side's value) get one half-row
/// where capacity permits. Others also gets a minimum band, even for tiny dust.
pub(super) fn band_sizes(
    values: &[(usize, f64)],
    budget: usize,
    pixels_per_usd: f64,
) -> Vec<usize> {
    if budget == 0 {
        return vec![0; values.len()];
    }
    let total: f64 = values.iter().map(|(_, value)| value).sum();
    let mut material: Vec<_> = values
        .iter()
        .enumerate()
        .filter(|(_, (index, v))| *v > 0.0 && (*v >= total * 0.005 || *index >= OTHERS_COLOR - 1))
        .map(|(i, _)| i)
        .collect();
    material.sort_by(|a, b| {
        values[*b]
            .1
            .total_cmp(&values[*a].1)
            .then_with(|| values[*a].0.cmp(&values[*b].0))
    });
    let mut minimum = vec![0; values.len()];
    for index in material.into_iter().take(budget) {
        minimum[index] = 1;
    }
    let ideal: Vec<_> = values
        .iter()
        .map(|(_, value)| value * pixels_per_usd)
        .collect();
    let mut sizes: Vec<_> = ideal
        .iter()
        .enumerate()
        .map(|(i, value)| (value.floor() as usize).max(minimum[i]))
        .collect();
    let mut used: usize = sizes.iter().sum();
    while used > budget {
        let index = (0..sizes.len())
            .filter(|i| sizes[*i] > minimum[*i])
            .max_by(|a, b| {
                (sizes[*a] as f64 - ideal[*a])
                    .total_cmp(&(sizes[*b] as f64 - ideal[*b]))
                    .then_with(|| values[*b].0.cmp(&values[*a].0))
            })
            .expect("minimum band allocation fits the budget");
        sizes[index] -= 1;
        used -= 1;
    }
    while used < budget {
        let index = (0..sizes.len())
            .filter(|i| values[*i].1 > 0.0)
            .max_by(|a, b| {
                (ideal[*a] - sizes[*a] as f64)
                    .total_cmp(&(ideal[*b] - sizes[*b] as f64))
                    .then_with(|| values[*b].0.cmp(&values[*a].0))
            })
            .expect("nonzero bar has an asset");
        sizes[index] += 1;
        used += 1;
    }
    sizes
}

pub(super) fn raster(
    area: Rect,
    sample: &HistorySample,
    series: &BTreeMap<String, AssetSeries>,
    scale: [f64; 2],
) -> Vec<Option<usize>> {
    // Only vertical resolution: every cell across a given row must be identical.
    let height = area.height as usize * 2;
    let mut pixels = vec![None; height];
    let per_usd = height as f64 / (scale[1] - scale[0]);
    let pixel = |value: f64| {
        ((scale[1] - value) * per_usd)
            .round()
            .clamp(0.0, height as f64) as usize
    };
    let mut positive = Vec::new();
    let mut negative = Vec::new();
    for (key, value) in &sample.assets {
        let (Some(asset), Some(value)) = (series.get(key), value.to_f64()) else {
            continue;
        };
        if value > 0.0 {
            positive.push((asset.color_index, value));
        } else if value < 0.0 {
            negative.push((asset.color_index, -value));
        }
    }
    positive.sort_by_key(|(index, _)| *index);
    negative.sort_by_key(|(index, _)| *index);
    let zero = pixel(0.0);
    let positive_budget = zero - pixel(positive.iter().map(|(_, v)| v).sum());
    let negative_budget = pixel(-negative.iter().map(|(_, v)| v).sum::<f64>()) - zero;
    let mut bottom = zero;
    for ((index, _), size) in positive
        .iter()
        .zip(band_sizes(&positive, positive_budget, per_usd))
    {
        for cell in &mut pixels[bottom - size..bottom] {
            *cell = Some(*index);
        }
        bottom -= size;
    }
    let mut top = zero;
    for ((index, _), size) in negative
        .iter()
        .zip(band_sizes(&negative, negative_budget, per_usd))
    {
        for cell in &mut pixels[top..top + size] {
            *cell = Some(*index);
        }
        top += size;
    }
    pixels
}

pub(super) fn render_bar(
    buf: &mut Buffer,
    area: Rect,
    sample: &HistorySample,
    series: &BTreeMap<String, AssetSeries>,
    scale: [f64; 2],
) -> BTreeSet<usize> {
    if area.is_empty() {
        return BTreeSet::new();
    }
    let pixels = raster(area, sample, series, scale);
    for row in 0..area.height {
        for column in 0..area.width {
            let offset = row as usize * 2;
            let (top, bottom) = (
                pixels[offset].map(asset_color),
                pixels[offset + 1].map(asset_color),
            );
            let (symbol, foreground, background) = match (top, bottom) {
                (Some(a), Some(b)) if a == b => ("█", a, Color::Reset),
                (Some(a), Some(b)) => ("▀", a, b),
                (Some(a), None) => ("▀", a, Color::Reset),
                (None, Some(b)) => ("▄", b, Color::Reset),
                (None, None) => continue,
            };
            buf[(area.x + column, area.y + row)]
                .set_symbol(symbol)
                .set_fg(foreground)
                .set_bg(background);
        }
    }
    if pixels.iter().all(Option::is_none) {
        for x in area.x..area.right() {
            buf[(x, area.bottom() - 1)]
                .set_symbol("·")
                .set_fg(Color::DarkGray);
        }
    }
    pixels.into_iter().flatten().collect()
}

pub(super) fn legend(
    samples: &[HistorySample],
    series: &BTreeMap<String, AssetSeries>,
    visible: &[(usize, Rect)],
    width: u16,
    painted: Option<&BTreeSet<usize>>,
) -> Vec<Line<'static>> {
    let mut totals = BTreeMap::<&str, f64>::new();
    for (index, _) in visible {
        for (key, value) in &samples[*index].assets {
            *totals.entry(key).or_default() += value.abs().to_f64().unwrap_or_default();
        }
    }
    let mut ranked: Vec<_> = totals
        .into_iter()
        .filter(|(key, value)| {
            *value > 0.0 && painted.is_none_or(|colors| colors.contains(&series[*key].color_index))
        })
        .collect();
    ranked.sort_by(|a, b| {
        let others = |key: &str| key == OTHERS_POSITIVE || key == OTHERS_NEGATIVE;
        others(b.0)
            .cmp(&others(a.0))
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.0.cmp(b.0))
    });
    let extra = ranked.len().saturating_sub(8);
    ranked.truncate(8);
    ranked.sort_by_key(|(key, _)| series[*key].color_index);
    let mut lines = vec![Line::default()];
    let mut omitted = extra;
    for (key, _) in ranked {
        let asset = &series[key];
        let label = legend_label(key, series);
        let name: String = label.chars().take(24).collect();
        let span = Span::styled(
            format!("■ {name}  "),
            Style::default().fg(asset_color(asset.color_index)),
        );
        let line = lines.last_mut().unwrap();
        if line.width() + span.width() > width as usize && !line.spans.is_empty() {
            if lines.len() == 3 {
                omitted += 1;
                continue;
            }
            lines.push(Line::default());
        }
        lines.last_mut().unwrap().spans.push(span);
    }
    if omitted > 0 {
        if lines.len() == 3 {
            lines.pop();
        }
        lines.push(Line::styled(
            "… more assets · focus graph",
            Style::default().fg(Color::DarkGray),
        ));
    }
    lines
}

impl Widget for StackedHistory<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let block = Block::default()
            .borders(Borders::ALL)
            .title(if self.focused {
                format!(" asset breakdown · {} · Enter: legend ", self.scope.label())
            } else {
                format!(" asset breakdown · {} · USD / refresh ", self.scope.label())
            })
            .border_style(Style::default().fg(if self.focused {
                Color::Cyan
            } else {
                Color::DarkGray
            }));
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width < 12 || inner.height < 5 {
            return;
        }
        let Some(raw_latest) = self.portfolio.history.back() else {
            Paragraph::new(
                "Waiting for the first portfolio snapshot.\nEach refresh adds a stacked USD bar.",
            )
            .render(inner, buf);
            return;
        };
        let latest = self.scope.sample(raw_latest);
        let axis_width = (inner.width / 3).min(9);
        let mut plot = Rect::new(
            inner.x + axis_width + 1,
            inner.y + 1,
            inner.width - axis_width - 1,
            1,
        );
        let (samples, series) =
            chart_window(self.portfolio, self.others_below_percent, plot, self.scope);
        let visible = columns(plot, samples.len());
        let mut legend_lines = legend(&samples, &series, &visible, inner.width, None);
        legend_lines.truncate((inner.height.saturating_sub(5)).min(3) as usize);
        let legend_rows = legend_lines.len();
        plot.height = inner.height - 2 - legend_rows as u16;
        let visible = columns(plot, samples.len());
        let scale = bounds(visible.iter().map(|(index, _)| &samples[*index]));
        let summary = format!(
            "Latest ${:.2}{}",
            latest.total_usd.round_dp(2),
            if latest.partial { " · partial" } else { "" }
        );
        Paragraph::new(summary)
            .style(Style::default().fg(if latest.partial {
                Color::Yellow
            } else {
                Color::White
            }))
            .render(Rect::new(inner.x, inner.y, inner.width, 1), buf);
        let axis_x = plot.x - 1;
        for y in plot.y..plot.bottom() {
            buf[(axis_x, y)].set_symbol("│").set_fg(Color::DarkGray);
        }
        for (y, value) in [(plot.y, scale[1]), (plot.bottom() - 1, scale[0])] {
            let label = dollars(value);
            let line = Line::from(label).alignment(Alignment::Right);
            Paragraph::new(line)
                .style(Style::default().fg(Color::DarkGray))
                .render(Rect::new(inner.x, y, axis_width, 1), buf);
        }
        if scale[0] < 0.0 && scale[1] > 0.0 {
            let zero = (plot.y as f64 + scale[1] / (scale[1] - scale[0]) * plot.height as f64)
                .floor() as u16;
            if zero < plot.bottom() {
                for x in plot.x..plot.right() {
                    buf[(x, zero)].set_symbol("─").set_fg(Color::DarkGray);
                }
            }
        }
        let mut painted = BTreeSet::new();
        for (index, rectangle) in &visible {
            painted.extend(render_bar(
                buf,
                *rectangle,
                &samples[*index],
                &series,
                scale,
            ));
        }
        let legend_lines = legend(&samples, &series, &visible, inner.width, Some(&painted));
        let oldest = visible.first().map(|(index, _)| samples[*index].at);
        let labels = format!(
            "{} → latest{}",
            oldest
                .map(|t| t.strftime("%H:%M:%S UTC").to_string())
                .unwrap_or_default(),
            if self.others_below_percent > Decimal::ZERO {
                format!(" · Others <{}%", self.others_below_percent.normalize())
            } else {
                String::new()
            }
        );
        Paragraph::new(labels)
            .style(Style::default().fg(Color::DarkGray))
            .alignment(Alignment::Right)
            .render(Rect::new(inner.x, plot.bottom(), inner.width, 1), buf);
        for (row, line) in legend_lines.into_iter().take(legend_rows).enumerate() {
            Paragraph::new(line).render(
                Rect::new(inner.x, plot.bottom() + 1 + row as u16, inner.width, 1),
                buf,
            );
        }
    }
}
