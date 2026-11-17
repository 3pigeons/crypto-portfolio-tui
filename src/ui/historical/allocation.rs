//! Selected-observation allocation and keyboard state, independent of live data.
use crate::{
    snapshots::{
        SnapshotArchive,
        allocation::{Allocation, AllocationItem, Grouping},
    },
    ui::{live_chart::asset_color, money},
};
use ratatui::{
    prelude::*,
    widgets::{Block, Cell, Paragraph, Row, Table, TableState, Wrap},
};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use std::collections::BTreeSet;

#[derive(Default)]
pub struct AllocationView {
    pub grouping: Grouping,
    pub table: TableState,
    pub data: Option<Allocation>,
    pub error: Option<String>,
    pub expanded: BTreeSet<Grouping>,
    loaded_id: Option<String>,
    row_keys: Vec<String>,
    others_row: Option<usize>,
    selected_in_others: bool,
}
impl AllocationView {
    pub fn load(&mut self, archive: &SnapshotArchive, id: Option<&str>, force: bool) {
        if !force && self.loaded_id.as_deref() == id {
            return;
        }
        self.loaded_id = id.map(str::to_owned);
        self.data = None;
        self.error = None;
        if let Some(id) = id {
            match archive
                .load_snapshot(id)
                .and_then(|s| Allocation::from_snapshot(&s))
            {
                Ok(data) => self.data = Some(data),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
    }
    pub fn cycle_grouping(&mut self) {
        self.grouping = self.grouping.next();
        self.table.select(Some(0));
        self.row_keys.clear();
    }
    pub fn move_selection(&mut self, down: bool, step: usize) {
        let Some(last) = self.row_keys.len().checked_sub(1) else {
            return;
        };
        let current = self.table.selected().unwrap_or(0).min(last);
        self.table.select(Some(if down {
            current.saturating_add(step).min(last)
        } else {
            current.saturating_sub(step)
        }));
    }
    pub fn select_end(&mut self, last: bool) {
        self.table.select(if last {
            self.row_keys.len().checked_sub(1)
        } else {
            (!self.row_keys.is_empty()).then_some(0)
        });
    }
    pub fn toggle_others(&mut self) {
        if !self.selected_in_others {
            return;
        }
        if !self.expanded.remove(&self.grouping) {
            self.expanded.insert(self.grouping);
        }
        self.table.select(self.others_row);
    }
}

/// Stable across rankings, snapshots, grouping switches and process restarts.
/// Identity includes chain and contract; a symbol alone never chooses a color.
pub fn allocation_color(key: &str) -> Color {
    if key.starts_with("others/") {
        return Color::Rgb(164, 170, 180);
    }
    let hash = key.bytes().fold(0xcbf29ce484222325u64, |hash, b| {
        (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    asset_color((hash % 65536) as usize + 16)
}

struct VisibleRow {
    item: AllocationItem,
    child: bool,
    others: bool,
}
pub(super) fn draw(
    frame: &mut Frame,
    view: &mut AllocationView,
    area: Rect,
    focused: bool,
    threshold: Decimal,
) {
    let border = Style::default().fg(if focused {
        Color::Cyan
    } else {
        Color::DarkGray
    });
    let block = Block::bordered()
        .border_style(border)
        .title(format!(" selected allocation · {} ", view.grouping.name()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if let Some(error) = &view.error {
        frame.render_widget(
            Paragraph::new(format!(
                "Allocation unavailable\n{error}\nr: reload saved files"
            ))
            .style(Style::default().fg(Color::Yellow))
            .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }
    let Some(data) = &view.data else {
        frame.render_widget(
            Paragraph::new("Select a saved observation to inspect its allocation.")
                .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    };
    let short_panel = area.height < 18;
    let chunks = Layout::vertical([
        Constraint::Length(if short_panel { 2 } else { 3 }),
        Constraint::Fill(1),
        Constraint::Length(if short_panel { 2 } else { 4 }),
    ])
    .split(inner);
    let totals = if short_panel {
        format!(
            "Assets {} · debt {} · net {}\n{} unpriced · {} net-only · g: group",
            money(Some(data.assets_usd)),
            money(Some(data.debt_usd)),
            money(Some(data.net_usd)),
            data.unpriced_positions,
            data.unresolved_positions,
        )
    } else {
        format!(
            "Assets/claims {}\nDebt/deficit {} · priced net {}\n% of priced assets · g: change grouping",
            money(Some(data.assets_usd)),
            money(Some(data.debt_usd)),
            money(Some(data.net_usd)),
        )
    };
    frame.render_widget(
        Paragraph::new(totals).style(Style::default().fg(Color::White)),
        chunks[0],
    );
    let grouped = match data.grouped(view.grouping, threshold) {
        Ok(rows) => rows,
        Err(error) => {
            frame.render_widget(Paragraph::new(error.to_string()), chunks[1]);
            return;
        }
    };
    let mut visible = Vec::new();
    view.others_row = None;
    for group in grouped {
        let others = !group.children.is_empty();
        if others {
            view.others_row = Some(visible.len());
        }
        visible.push(VisibleRow {
            item: group.item,
            child: false,
            others,
        });
        if others && view.expanded.contains(&view.grouping) {
            visible.extend(group.children.into_iter().map(|item| VisibleRow {
                item,
                child: true,
                others: false,
            }));
        }
    }
    let selected_key = view
        .table
        .selected()
        .and_then(|i| view.row_keys.get(i))
        .cloned();
    let keys: Vec<_> = visible.iter().map(|r| r.item.key.clone()).collect();
    if keys != view.row_keys {
        let next = selected_key
            .as_ref()
            .and_then(|key| keys.iter().position(|k| k == key))
            .or_else(|| (!keys.is_empty()).then_some(0));
        view.table.select(next);
        view.row_keys = keys;
    }
    let selected = view.table.selected().and_then(|i| visible.get(i));
    view.selected_in_others = selected.is_some_and(|r| r.others || r.child);
    let width = chunks[1].width;
    let compact = width < 55;
    let fixed = if compact { 25 } else { 34 };
    let bar_width = width.saturating_sub(fixed).max(1) as usize;
    let label_width = visible
        .iter()
        .map(|r| r.item.label.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(6, 20);
    let inline_bar_width = bar_width.saturating_sub(label_width + 3);
    let rows = visible.iter().map(|r| {
        let color = allocation_color(&r.item.key);
        let marker = if r.child {
            "  "
        } else if r.others {
            if view.expanded.contains(&view.grouping) {
                "▾ "
            } else {
                "▸ "
            }
        } else {
            "■ "
        };
        let percentage = share(r.item.assets_usd, data.assets_usd);
        let name = if short_panel {
            let label = if r.item.label.chars().count() > label_width {
                format!(
                    "{}…",
                    r.item
                        .label
                        .chars()
                        .take(label_width - 1)
                        .collect::<String>()
                )
            } else {
                r.item.label.clone()
            };
            Cell::from(Line::styled(
                format!(
                    "{marker}{label:<label_width$} {}",
                    horizontal_bar(percentage, inline_bar_width)
                ),
                Style::default().fg(color),
            ))
        } else {
            Cell::from(vec![
                Line::styled(
                    format!("{marker}{}", r.item.label),
                    Style::default().fg(color),
                ),
                Line::styled(
                    horizontal_bar(percentage, bar_width),
                    Style::default().fg(color),
                ),
            ])
        };
        let mut cells = vec![
            name,
            Cell::from(money(Some(r.item.assets_usd))),
            Cell::from(format!("{percentage:.1}%")),
        ];
        if !compact {
            cells.push(
                Cell::from(money(Some(r.item.debt_usd)))
                    .style(Style::default().fg(Color::LightRed)),
            );
        }
        Row::new(cells).height(if short_panel { 1 } else { 2 })
    });
    let mut constraints = vec![
        Constraint::Fill(1),
        Constraint::Length(12),
        Constraint::Length(7),
    ];
    let mut headers = vec!["USD allocation", "Assets", "% assets"];
    if !compact {
        constraints.push(Constraint::Length(11));
        headers.push("Debt");
    }
    let table = Table::new(rows, constraints)
        .header(Row::new(headers).bold())
        .highlight_symbol("› ")
        .row_highlight_style(Style::default().bg(Color::DarkGray));
    frame.render_stateful_widget(table, chunks[1], &mut view.table);
    let details = selected
        .map(|r| {
            format!(
                "{} · debt/deficit {}\n{}",
                r.item.label,
                money(Some(r.item.debt_usd)),
                r.item.identity
            )
        })
        .unwrap_or_else(|| "No priced allocation; unpriced claims are not treated as zero.".into());
    let coverage = if data.unresolved_positions > 0 {
        format!(
            "{} unpriced excluded · {} net-only: gross exposure unavailable",
            data.unpriced_positions, data.unresolved_positions
        )
    } else {
        format!("{} unpriced position(s) excluded", data.unpriced_positions)
    };
    frame.render_widget(
        Paragraph::new(if short_panel {
            details
        } else {
            format!("{coverage}\n{details}")
        })
        .wrap(Wrap { trim: false }),
        chunks[2],
    );
}

fn share(value: Decimal, total: Decimal) -> Decimal {
    if total <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    value
        .checked_div(total)
        .and_then(|v| v.checked_mul(Decimal::ONE_HUNDRED))
        .unwrap_or(Decimal::ZERO)
}
fn horizontal_bar(percent: Decimal, width: usize) -> String {
    let eighths = (percent.to_f64().unwrap_or(0.0).clamp(0.0, 100.0) / 100.0 * width as f64 * 8.0)
        .round() as usize;
    let full = (eighths / 8).min(width);
    let remainder = eighths % 8;
    let mut bar = "█".repeat(full);
    if remainder > 0 && full < width {
        bar.push([' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'][remainder]);
    }
    bar
}
