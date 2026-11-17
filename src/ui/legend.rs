//! Full legend and Others expansion, rendered alongside the portfolio chart.
use super::{LegendGroupSelection, View, live_chart, money, panel};
use crate::{config::ChartConfig, model::Portfolio};
use ratatui::{
    prelude::*,
    widgets::{Cell, Clear, Paragraph, Row, Table, Wrap},
};
use rust_decimal::Decimal;
use std::collections::BTreeSet;

struct LegendRow<'a> {
    key: String,
    asset: &'a live_chart::LegendAsset,
    group: Option<(&'a str, usize)>,
    child: bool,
    expanded: bool,
}

fn legend_rows<'a>(
    assets: &'a [live_chart::LegendAsset],
    expanded: &BTreeSet<String>,
) -> Vec<LegendRow<'a>> {
    let mut rows = Vec::new();
    for asset in assets {
        let parent_row = rows.len();
        let group = (!asset.children.is_empty()).then_some((asset.key.as_str(), parent_row));
        let is_expanded = group.is_some() && expanded.contains(&asset.key);
        rows.push(LegendRow {
            key: asset.key.clone(),
            asset,
            group,
            child: false,
            expanded: is_expanded,
        });
        if is_expanded {
            rows.extend(asset.children.iter().map(|child| LegendRow {
                key: format!("{}/{}", asset.key, child.key),
                asset: child,
                group,
                child: true,
                expanded: false,
            }));
        }
    }
    rows
}

fn percent(value: Option<Decimal>) -> String {
    value
        .map(|value| format!("{value:.2}%"))
        .unwrap_or_else(|| "—".into())
}

pub(super) fn draw_chart_and_legend(
    frame: &mut Frame,
    portfolio: &Portfolio,
    view: &mut View,
    chart: &ChartConfig,
    area: Rect,
    details_area: Rect,
) {
    // Keep the chart's width (and therefore its history window) unchanged.
    // Both panes gain the protocol table's height for direct comparison.
    let panes =
        Layout::horizontal([Constraint::Percentage(58), Constraint::Percentage(42)]).split(area);
    let scope = live_chart::HistoryScope {
        chain: view.chain.as_deref(),
        wallet: view.wallet.as_deref(),
    };
    let assets = live_chart::scoped_legend_assets(
        portfolio,
        chart.others_below_percent,
        panes[1].width,
        scope,
    );
    let rows = legend_rows(&assets, &view.expanded_others);
    frame.render_widget(Clear, area);
    frame.render_widget(
        live_chart::StackedHistory {
            portfolio,
            others_below_percent: chart.others_below_percent,
            focused: false,
            scope,
        },
        panes[1],
    );
    let block = panel(
        format!(" full chart legend · {} assets ", assets.len()),
        true,
    );
    let inner = block.inner(panes[0]);
    frame.render_widget(block, panes[0]);
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .split(inner);
    let previous_key = view
        .legend_table
        .selected()
        .and_then(|index| view.legend_row_keys.get(index));
    let selected = if rows.is_empty() {
        None
    } else {
        Some(
            previous_key
                .and_then(|key| rows.iter().position(|row| &row.key == key))
                .unwrap_or_else(|| {
                    view.legend_table
                        .selected()
                        .unwrap_or(0)
                        .min(rows.len() - 1)
                }),
        )
    };
    view.legend_table.select(selected);
    view.legend_row_keys = rows.iter().map(|row| row.key.clone()).collect();
    view.legend_group = selected
        .and_then(|index| rows[index].group)
        .map(|(key, parent_row)| LegendGroupSelection {
            key: key.into(),
            parent_row,
        });
    let selected_group = view
        .legend_group
        .as_ref()
        .and_then(|group| assets.iter().find(|asset| asset.key == group.key));
    let summary = selected_group
        .map(|group| {
            format!(
                "{} total {} · {} assets",
                group.label,
                money(Some(group.latest_usd)),
                group.children.len()
            )
        })
        .unwrap_or_else(|| "Latest USD · matching chart colors".into());
    frame.render_widget(Paragraph::new(summary), chunks[0]);
    let show_percent_columns = inner.width >= 75;
    let widths = if show_percent_columns {
        vec![
            Constraint::Fill(1),
            Constraint::Length(14),
            Constraint::Length(10),
            Constraint::Length(10),
        ]
    } else {
        vec![Constraint::Fill(1), Constraint::Length(14)]
    };
    let headers = if show_percent_columns {
        vec![
            "Asset / protocol position",
            "Latest USD",
            "% port.",
            "% Others",
        ]
    } else {
        vec!["Asset / protocol position", "Latest USD"]
    };
    let table = Table::new(
        rows.iter().map(|row| {
            let asset = row.asset;
            let prefix = if row.child {
                "  ↳ "
            } else if row.group.is_some() {
                if row.expanded { "▾ " } else { "▸ " }
            } else {
                "■ "
            };
            let mut cells = vec![
                Cell::from(Span::styled(
                    format!("{prefix}{}", asset.label),
                    Style::default().fg(live_chart::asset_color(asset.color_index)),
                )),
                Cell::from(if asset.latest_usd.is_zero() {
                    "history only".into()
                } else {
                    money(Some(asset.latest_usd))
                }),
            ];
            if show_percent_columns {
                cells.extend([
                    Cell::from(percent(asset.portfolio_percent)),
                    Cell::from(percent(asset.others_percent)),
                ]);
            }
            Row::new(cells)
        }),
        widths,
    )
    .header(Row::new(headers).bold())
    .row_highlight_style(Style::default().bg(Color::DarkGray))
    .highlight_symbol("› ");
    frame.render_stateful_widget(table, chunks[1], &mut view.legend_table);
    let details = selected
        .map(|index| {
            let row = &rows[index];
            let asset = row.asset;
            let value = if asset.latest_usd.is_zero() {
                "history only".into()
            } else {
                money(Some(asset.latest_usd))
            };
            let explanation = if row.child {
                let group = selected_group.expect("A child row has a parent group");
                format!("{} total {} · Enter: collapse group.", group.label, money(Some(group.latest_usd)))
            } else if row.group.is_some() {
                if row.expanded { "Others is expanded. Enter: collapse group.".into() } else { "Enter: expand Others into its individual assets.".into() }
            } else {
                "Latest-bar values; history-only series have no value in the latest bar. Enter: close.".into()
            };
            format!("{}\nLatest USD: {value} · portfolio {} · Others {}\n{explanation}\n↑↓/PgUp/PgDn: browse · Esc/q: close · Tab/Shift+Tab: change panel", asset.label, percent(asset.portfolio_percent), percent(asset.others_percent))
        })
        .unwrap_or_else(|| "Waiting for the first portfolio snapshot.".into());
    frame.render_widget(Clear, details_area);
    frame.render_widget(
        Paragraph::new(details)
            .wrap(Wrap { trim: false })
            .block(panel(" legend details ".into(), false)),
        details_area,
    );
    let action = if view.legend_group.is_some() {
        "Enter: expand/collapse Others · Esc/q: close"
    } else {
        "Enter/Esc/q: close"
    };
    frame.render_widget(
        Paragraph::new(format!("↑↓/PgUp/PgDn: browse · {action}"))
            .style(Style::default().fg(Color::DarkGray)),
        chunks[2],
    );
}
