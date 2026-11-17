//! Durable manually captured net worth, plotted against real UTC timestamps.
pub mod allocation;
mod dashboard;
use super::money;
use crate::snapshots::{SnapshotArchive, SnapshotPoint, SnapshotStore, coverage};
use jiff::Timestamp;
use ratatui::{
    prelude::*,
    widgets::{
        Axis, Block, Borders, Cell, Chart, Dataset, GraphType, Paragraph, Row, Table, TableState,
        Wrap,
    },
};
use rust_decimal::prelude::ToPrimitive;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum HistoricalFocus {
    #[default]
    Snapshots,
    Allocation,
    Activity,
}

#[derive(Default)]
pub struct HistoricalView {
    pub allocation: allocation::AllocationView,
    pub focus: HistoricalFocus,
    pub enabled: bool,
    pub offline: bool,
    pub archive: SnapshotArchive,
    pub table: TableState,
    pub load_error: Option<String>,
}
impl HistoricalView {
    pub fn reload(&mut self, store: &SnapshotStore) {
        let previous = self
            .table
            .selected()
            .and_then(|i| self.archive.points.get(i));
        let selected_id = previous.map(|p| p.id.clone());
        let followed_latest = self
            .table
            .selected()
            .is_none_or(|i| i + 1 >= self.archive.points.len());
        match self.archive.reload(store.directory()) {
            Ok(changed) => {
                self.load_error = None;
                let selected = if followed_latest {
                    self.archive.points.len().checked_sub(1)
                } else {
                    self.archive
                        .points
                        .iter()
                        .position(|p| Some(&p.id) == selected_id.as_ref())
                        .or_else(|| self.archive.points.len().checked_sub(1))
                };
                self.table.select(selected);
                self.sync_allocation(changed || self.allocation.error.is_some());
            }
            Err(error) => self.load_error = Some(format!("{error:#}")),
        }
    }
    pub fn sync_allocation(&mut self, force: bool) {
        let id = self
            .table
            .selected()
            .and_then(|i| self.archive.points.get(i))
            .map(|p| p.id.as_str());
        self.allocation.load(&self.archive, id, force);
    }
    pub fn cycle_focus(&mut self) {
        self.cycle_panel(false, false);
    }
    pub fn cycle_panel(&mut self, backwards: bool, activity_available: bool) {
        let panels = if activity_available {
            &[
                HistoricalFocus::Snapshots,
                HistoricalFocus::Allocation,
                HistoricalFocus::Activity,
            ][..]
        } else {
            &[HistoricalFocus::Snapshots, HistoricalFocus::Allocation][..]
        };
        let current = panels
            .iter()
            .position(|panel| *panel == self.focus)
            .unwrap_or(0);
        let next = if backwards {
            (current + panels.len() - 1) % panels.len()
        } else {
            (current + 1) % panels.len()
        };
        self.focus = panels[next];
    }
    pub fn move_focused(&mut self, down: bool, steps: usize) {
        if self.focus == HistoricalFocus::Allocation {
            self.allocation.move_selection(down, steps);
        } else if self.focus == HistoricalFocus::Snapshots {
            self.move_selection(down, steps);
        }
    }
    pub fn select_focused_end(&mut self, last: bool) {
        if self.focus == HistoricalFocus::Allocation {
            self.allocation.select_end(last);
        } else if self.focus == HistoricalFocus::Snapshots {
            self.select_end(last);
        }
    }
    pub fn move_selection(&mut self, forward: bool, steps: usize) {
        let Some(last) = self.archive.points.len().checked_sub(1) else {
            return;
        };
        let current = self.table.selected().unwrap_or(last).min(last);
        self.table.select(Some(if forward {
            current.saturating_add(steps).min(last)
        } else {
            current.saturating_sub(steps)
        }));
        self.sync_allocation(false);
    }
    pub fn select_end(&mut self, latest: bool) {
        self.table.select(if latest {
            self.archive.points.len().checked_sub(1)
        } else {
            (!self.archive.points.is_empty()).then_some(0)
        });
        self.sync_allocation(false);
    }
}

/// A continuous priced-value series. Yellow markers identify a change in
/// excluded holdings, source availability or tracked scope, rather than a
/// persistent warning for an otherwise comparable series of observations.
#[derive(Default)]
pub struct Timeline {
    pub points: Vec<(f64, f64)>,
    pub coverage_changes: Vec<(f64, f64)>,
}
pub fn timeline(points: &[SnapshotPoint]) -> Timeline {
    let mut result = Timeline::default();
    for (i, point) in points.iter().enumerate() {
        let coordinate = (
            point.captured_at.as_millisecond() as f64 / 1000.0,
            point.net_worth_usd.to_f64().unwrap_or(0.0),
        );
        result.points.push(coordinate);
        if i > 0 && !coverage::changes(&points[i - 1], point).is_empty() {
            result.coverage_changes.push(coordinate);
        }
    }
    result
}

pub(super) fn draw(
    frame: &mut Frame,
    view: &mut HistoricalView,
    activity: &mut super::activity::ActivityView,
    threshold: rust_decimal::Decimal,
) {
    if activity.available {
        dashboard::draw(frame, view, activity, threshold);
    } else {
        draw_portfolio(frame, view, threshold, frame.area());
    }
}

fn draw_portfolio(
    frame: &mut Frame,
    view: &mut HistoricalView,
    threshold: rust_decimal::Decimal,
    area: Rect,
) {
    view.sync_allocation(false);
    if area.width < 70 || area.height < 20 {
        frame.render_widget(Paragraph::new("Historical net worth\nResize to at least 70 × 20.\nt: live/history  r: reload  q: quit").block(Block::bordered()),area);
        return;
    }
    let narrow_allocation = area.width < 120 && view.focus == HistoricalFocus::Allocation;
    let chunks = Layout::vertical([
        Constraint::Length(if narrow_allocation { 3 } else { 4 }),
        Constraint::Fill(1),
        Constraint::Length(if narrow_allocation { 4 } else { 8 }),
        Constraint::Length(if narrow_allocation { 2 } else { 4 }),
        Constraint::Length(1),
    ])
    .split(area);
    let points = &view.archive.points;
    let last = points.last();
    let latest = last
        .map(|point| money(Some(point.net_worth_usd)))
        .unwrap_or_else(|| "no saved snapshots".into());
    frame.render_widget(Paragraph::new(format!(" HISTORICAL · {} saved snapshots · priced net worth {latest}\n UTC capture times · changes include deposits, withdrawals and price-coverage changes",points.len()))
        .block(Block::default().borders(Borders::BOTTOM).title(" crypto-portfolio-tui · historical ")),chunks[0]);
    if points.is_empty() {
        frame.render_widget(Paragraph::new("No saved snapshots yet.\n\nRun crypto-portfolio-tui --snapshot to capture the configured wallets.\nUse the same --config and --snapshots-dir as this view.\nSnapshots persist on disk; live refreshes do not add historical points.")
            .wrap(Wrap{trim:false}).block(Block::bordered().title(" priced net worth · USD ")),chunks[1]);
    } else {
        if area.width >= 120 {
            let panels =
                Layout::horizontal([Constraint::Percentage(58), Constraint::Percentage(42)])
                    .split(chunks[1]);
            draw_timeline(frame, points, view.table.selected(), panels[0]);
            allocation::draw(
                frame,
                &mut view.allocation,
                panels[1],
                view.focus == HistoricalFocus::Allocation,
                threshold,
            );
        } else if view.focus == HistoricalFocus::Allocation {
            allocation::draw(frame, &mut view.allocation, chunks[1], true, threshold);
        } else {
            draw_timeline(frame, points, view.table.selected(), chunks[1]);
        }
    }
    draw_observations(frame, view, chunks[2], chunks[3]);
    let footer = if view.offline {
        " Tab: panel  ←→: snapshot  ↑↓: row  g: group  Enter: Others  r: reload  q: quit"
    } else {
        " t: live  Tab: panel  ←→: snapshot  ↑↓: row  g: group  Enter: Others  r: reload  q: quit"
    };
    frame.render_widget(
        Paragraph::new(footer).style(Style::default().fg(Color::DarkGray)),
        chunks[4],
    );
}

fn draw_observations(
    frame: &mut Frame,
    view: &mut HistoricalView,
    table_area: Rect,
    details_area: Rect,
) {
    let points = &view.archive.points;
    let rows = points.iter().map(|point| {
        Row::new([
            Cell::from(point.captured_at.strftime("%Y-%m-%d %H:%M:%S").to_string()),
            Cell::from(money(Some(point.net_worth_usd))),
        ])
    });
    let table = Table::new(rows, [Constraint::Length(21), Constraint::Fill(1)])
        .header(Row::new(["captured · UTC", "priced net worth · USD"]).bold())
        .block(
            Block::bordered()
                .title(" saved observations · ←→ to select ")
                .border_style(
                    Style::default().fg(if view.focus == HistoricalFocus::Snapshots {
                        Color::Cyan
                    } else {
                        Color::DarkGray
                    }),
                ),
        )
        .row_highlight_style(Style::default().bg(Color::DarkGray))
        .highlight_symbol("› ");
    frame.render_stateful_widget(table, table_area, &mut view.table);
    let details = view
        .table
        .selected()
        .and_then(|i| points.get(i).map(|point| (i, point)))
        .map(|(i, point)| {
            let changes = if i > 0 {
                coverage::changes(&points[i - 1], point)
            } else {
                Vec::new()
            };
            let context = if changes.is_empty() {
                point
                    .chains
                    .iter()
                    .map(|(chain, observation)| {
                        let cursor = observation
                            .state_cursor
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "API state".into());
                        format!("{chain}: {cursor}")
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            } else {
                format!("Coverage changed vs previous: {}", changes.join("; "))
            };
            format!(
                "{} · wallets {} · chains {}\n{} unpriced holdings excluded · {} unverified · {} source errors · {} coverage notes\n{}",
                point.captured_at,
                point.wallet_count,
                point.chains.len(),
                point.unpriced_positions,
                point.unverified_positions,
                point.source_errors,
                point.coverage_notices,
                context,
            )
        })
        .unwrap_or_else(|| {
            "Only explicitly saved observations appear here. No backfilled or interpolated balances are fetched.".into()
        });
    let warning = view.load_error.as_ref().cloned().or_else(|| {
        view.archive
            .warnings
            .first()
            .map(|s| format!("{} skipped file(s): {s}", view.archive.warnings.len()))
    });
    frame.render_widget(
        Paragraph::new(warning.unwrap_or(details))
            .wrap(Wrap { trim: false })
            .block(Block::default().borders(Borders::TOP)),
        details_area,
    );
}

fn draw_timeline(frame: &mut Frame, points: &[SnapshotPoint], selected: Option<usize>, area: Rect) {
    let data = timeline(points);
    let mut datasets = vec![
        Dataset::default()
            .data(&data.points)
            .graph_type(GraphType::Line)
            .marker(symbols::Marker::Braille)
            .style(Style::default().fg(Color::Cyan)),
        Dataset::default()
            .name("Priced net worth")
            .data(&data.points)
            .graph_type(GraphType::Scatter)
            .marker(symbols::Marker::Dot)
            .style(Style::default().fg(Color::Cyan)),
    ];
    if !data.coverage_changes.is_empty() {
        datasets.push(
            Dataset::default()
                .name("Coverage change")
                .data(&data.coverage_changes)
                .graph_type(GraphType::Scatter)
                .marker(symbols::Marker::Dot)
                .style(Style::default().fg(Color::Yellow)),
        );
    }
    let selected_data: Vec<_> = selected
        .and_then(|i| points.get(i))
        .map(|p| {
            vec![(
                p.captured_at.as_millisecond() as f64 / 1000.0,
                p.net_worth_usd.to_f64().unwrap_or(0.0),
            )]
        })
        .unwrap_or_default();
    datasets.push(
        Dataset::default()
            .name("Selected")
            .data(&selected_data)
            .graph_type(GraphType::Scatter)
            .marker(symbols::Marker::Dot)
            .style(Style::default().fg(Color::White)),
    );
    let first = points[0].captured_at.as_millisecond() as f64 / 1000.0;
    let last = points.last().unwrap().captured_at.as_millisecond() as f64 / 1000.0;
    let (x_min, x_max) = if first == last {
        (first - 1.0, last + 1.0)
    } else {
        (first, last)
    };
    let values: Vec<_> = points
        .iter()
        .filter_map(|p| p.net_worth_usd.to_f64())
        .collect();
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let padding = ((max - min) * 0.1).max(max.abs() * 0.01).max(1.0);
    let (y_min, y_max) = (min - padding, max + padding);
    let time_labels = [x_min, (x_min + x_max) / 2.0, x_max]
        .into_iter()
        .map(|t| {
            let format = if x_max - x_min >= 86400.0 {
                "%Y-%m-%d"
            } else {
                "%H:%M:%S"
            };
            Timestamp::new(t as i64, 0)
                .ok()
                .map(|t| t.strftime(format).to_string())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>();
    let usd_labels = [y_min, (y_min + y_max) / 2.0, y_max]
        .into_iter()
        .map(|v| {
            if v.abs() >= 1_000_000.0 {
                format!("${:.2}m", v / 1_000_000.0)
            } else if v.abs() >= 1000.0 {
                format!("${:.1}k", v / 1000.0)
            } else {
                format!("${v:.2}")
            }
        })
        .collect::<Vec<_>>();
    frame.render_widget(
        Chart::new(datasets)
            .hidden_legend_constraints((Constraint::Length(0), Constraint::Length(0)))
            .block(
                Block::bordered()
                    .title(" all-chain priced net worth · USD / captured time ")
                    .title_bottom(Line::from(vec![
                        Span::styled(" ● Priced net worth ", Style::default().fg(Color::Cyan)),
                        Span::styled(" ● Coverage change ", Style::default().fg(Color::Yellow)),
                        Span::styled(" ● Selected ", Style::default().fg(Color::White)),
                    ])),
            )
            .x_axis(
                Axis::default()
                    .title("UTC")
                    .bounds([x_min, x_max])
                    .labels(time_labels),
            )
            .y_axis(
                Axis::default()
                    .title("USD")
                    .bounds([y_min, y_max])
                    .labels(usd_labels),
            ),
        area,
    );
}
