//! One history page: saved portfolio observations and independent recent activity.
use super::{HistoricalFocus, HistoricalView, allocation, draw_observations, draw_timeline, money};
use crate::ui::activity::{ActivityView, draw_panel};
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Paragraph, Wrap},
};
use rust_decimal::Decimal;

pub(super) fn draw(
    frame: &mut Frame,
    view: &mut HistoricalView,
    activity: &mut ActivityView,
    threshold: Decimal,
) {
    let area = frame.area();
    if area.width < 70 || area.height < 20 {
        frame.render_widget(Paragraph::new("Historical portfolio and recent activity\nResize to at least 70 × 20.\nt: live  q: quit").block(Block::bordered()),area);
        return;
    }
    view.sync_allocation(false);
    let page = Layout::vertical([
        Constraint::Length(3),
        Constraint::Fill(1),
        Constraint::Length(2),
    ])
    .split(area);
    let latest = view
        .archive
        .points
        .last()
        .map(|point| money(Some(point.net_worth_usd)))
        .unwrap_or_else(|| "no saved snapshots".into());
    let mut header = vec![Line::from(format!(
        " HISTORICAL · {} saved snapshots · priced net worth {latest}",
        view.archive.points.len()
    ))];
    let panels = [
        (HistoricalFocus::Snapshots, "Snapshots"),
        (HistoricalFocus::Allocation, "Allocation"),
        (HistoricalFocus::Activity, "Recent activity"),
    ];
    let mut tabs = vec![Span::raw(" ")];
    for (focus, label) in panels {
        tabs.push(Span::styled(
            format!(" {label} "),
            Style::default().fg(if view.focus == focus {
                Color::Cyan
            } else {
                Color::DarkGray
            }),
        ));
    }
    header.push(Line::from(tabs));
    frame.render_widget(
        Paragraph::new(header).block(Block::default().borders(Borders::BOTTOM)),
        page[0],
    );
    let wide = area.width >= 140 && area.height >= 34;
    if wide {
        let columns = Layout::horizontal([Constraint::Percentage(63), Constraint::Percentage(37)])
            .split(page[1]);
        let left = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Fill(1),
            Constraint::Length(6),
            Constraint::Length(4),
        ])
        .split(columns[0]);
        draw_graph(frame, view, left[0]);
        allocation::draw(
            frame,
            &mut view.allocation,
            left[1],
            view.focus == HistoricalFocus::Allocation,
            threshold,
        );
        draw_observations(frame, view, left[2], left[3]);
        draw_panel(
            frame,
            activity,
            columns[1],
            view.focus == HistoricalFocus::Activity,
        );
    } else if view.focus == HistoricalFocus::Activity {
        // The graph stays visible while transactions are selected, even when
        // a right column would make both tables too narrow to read.
        let panels = Layout::vertical([Constraint::Fill(1), Constraint::Fill(2)]).split(page[1]);
        draw_graph(frame, view, panels[0]);
        draw_panel(frame, activity, panels[1], true);
    } else if view.focus == HistoricalFocus::Allocation {
        allocation::draw(frame, &mut view.allocation, page[1], true, threshold);
    } else {
        let panels = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(5),
            Constraint::Length(4),
        ])
        .split(page[1]);
        draw_graph(frame, view, panels[0]);
        draw_observations(frame, view, panels[1], panels[2]);
    }
    let footer = if view.focus == HistoricalFocus::Activity {
        " Tab: panel  ←→: snapshot  ↑↓: row  Enter: details  PgUp/Dn: scroll\n c: chain  w: wallet  r: refresh  t: live  q: quit"
    } else {
        " Tab: panel  ←→: snapshot  ↑↓: row  g: group  Enter: Others\n r: reload snapshots  t: live  q: quit"
    };
    frame.render_widget(
        Paragraph::new(footer).style(Style::default().fg(Color::DarkGray)),
        page[2],
    );
}
fn draw_graph(frame: &mut Frame, view: &HistoricalView, area: Rect) {
    if view.archive.points.is_empty() {
        frame.render_widget(Paragraph::new("No saved snapshots yet.\nPress s in live tracking or run --snapshot to save your portfolio.\nRecent activity can be browsed independently.")
            .wrap(Wrap {trim:false}).block(Block::bordered().title(" priced net worth · USD ")),area);
    } else {
        draw_timeline(frame, &view.archive.points, view.table.selected(), area);
    }
}
