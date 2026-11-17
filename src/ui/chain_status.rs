//! Compact live-chain health and a read-only detail panel. Both use the same
//! committed state as the portfolio; opening the panel makes no network calls.
use super::{View, cursor_unit, issues::Issues};
use crate::model::{ChainStatus, Portfolio};
use jiff::Timestamp;
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, Wrap},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Health {
    Current,
    Refreshing,
    Waiting,
    Failed,
    Stale,
    Paused,
}
impl Health {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Current => "●",
            Self::Refreshing => "↻",
            Self::Waiting => "…",
            Self::Paused => "‖",
            Self::Failed | Self::Stale => "!",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Refreshing => "refreshing",
            Self::Waiting => "waiting",
            Self::Failed => "failed",
            Self::Stale => "stale",
            Self::Paused => "paused",
        }
    }
    pub fn color(self) -> Color {
        match self {
            Self::Current => Color::LightGreen,
            Self::Refreshing => Color::Yellow,
            Self::Waiting | Self::Paused => Color::DarkGray,
            Self::Failed | Self::Stale => Color::LightRed,
        }
    }
}
fn belongs(key: &str, chain: &str) -> bool {
    key.split('/').next() == Some(chain)
}

pub fn health(portfolio: &Portfolio, chain: &str, status: &ChainStatus) -> Health {
    if !portfolio.collection.chain_active(chain) && !status.refreshing {
        return Health::Paused;
    }
    if portfolio
        .errors
        .keys()
        .any(|key| belongs(key, chain) && key != &format!("{chain}/initial"))
    {
        return Health::Failed;
    }
    if status.refreshing {
        return Health::Refreshing;
    }
    let sources: Vec<_> = portfolio
        .sources
        .values()
        .filter(|s| s.chain == chain)
        .collect();
    if sources.is_empty() {
        return Health::Waiting;
    }
    // Avoid guessing a wall-clock deadline for different chains/providers.
    // A non-refreshing chain is overdue after missing a whole extra cadence.
    let balance = status
        .snapshot_cursor
        .or_else(|| sources.iter().map(|s| s.cursor).max());
    if let (Some(head), Some(next), Some(balance)) =
        (status.cursor, status.next_refresh_cursor, balance)
    {
        let cadence = next.saturating_sub(balance);
        if cadence > 0 && head >= next.saturating_add(cadence) {
            return Health::Stale;
        }
    }
    Health::Current
}
fn abbreviation(chain: &str) -> String {
    match chain {
        "arbitrum" => "ARB",
        "avalanche" => "AVAX",
        "base" => "BASE",
        "bsc" => "BSC",
        "bitcoin" => "BTC",
        "ethereum" => "ETH",
        "hyperliquid" => "HYPE",
        "lighter" => "LIGHT",
        "monad" => "MON",
        "robinhood" => "RH",
        "solana" => "SOL",
        "thru" => "THRU",
        other => other,
    }
    .to_uppercase()
}
fn value(value: Option<u64>) -> String {
    value.map(|v| v.to_string()).unwrap_or_else(|| "…".into())
}
fn uses_local_timer(chain: &str) -> bool {
    matches!(chain, "lighter" | "bitcoin")
}
fn cursor_value(chain: &str, cursor: Option<u64>) -> String {
    if uses_local_timer(chain) {
        return cursor
            .and_then(|n| i64::try_from(n).ok())
            .and_then(|n| Timestamp::from_second(n).ok())
            .map(|at| at.strftime("%H:%M:%S").to_string())
            .unwrap_or_else(|| "…".into());
    }
    value(cursor)
}
fn age(status: &ChainStatus, now: Timestamp) -> String {
    status
        .last_head_at
        .map(|at| format!("{}s", (now - at).as_secs().max(0)))
        .unwrap_or_else(|| "—".into())
}
fn balances(portfolio: &Portfolio, chain: &str, status: &ChainStatus) -> String {
    if let Some(cursor) = status.snapshot_cursor {
        return cursor.to_string();
    }
    let mut slots = portfolio
        .sources
        .values()
        .filter(|source| source.chain == chain)
        .filter_map(|source| source.state_cursor);
    if slots
        .next()
        .is_some_and(|first| slots.any(|other| other != first))
    {
        "mixed/cached".into()
    } else if portfolio
        .sources
        .values()
        .any(|source| source.chain == chain)
    {
        if chain == "solana"
            && portfolio
                .sources
                .values()
                .any(|source| source.chain == chain && source.source == "Wallet")
        {
            "RPC batches".into()
        } else {
            "API state".into()
        }
    } else {
        "…".into()
    }
}

pub fn header_line(portfolio: &Portfolio, selected: Option<&str>, width: u16) -> Line<'static> {
    if let Some((chain, status)) = selected.and_then(|chain| portfolio.chains.get_key_value(chain))
    {
        let h = health(portfolio, chain, status);
        return Line::from(vec![
            Span::styled(
                format!(" {} {} ", chain, h.symbol()),
                Style::default().fg(h.color()),
            ),
            Span::raw(format!(
                "{} {} {} · balances {} · next {} · {} {} · i: status",
                if uses_local_timer(chain) {
                    "timer"
                } else {
                    "head"
                },
                cursor_unit(chain),
                cursor_value(chain, status.cursor),
                balances(portfolio, chain, status),
                cursor_value(chain, status.next_refresh_cursor),
                if uses_local_timer(chain) {
                    "timer"
                } else {
                    "head"
                },
                age(status, Timestamp::now())
            )),
        ]);
    }
    let mut spans = vec![Span::raw(" ")];
    let hint = " i: status";
    let budget = (width as usize).saturating_sub(hint.len() + 1);
    let mut used = 1;
    let total = portfolio.chains.len();
    for (i, (chain, status)) in portfolio.chains.iter().enumerate() {
        let h = health(portfolio, chain, status);
        let chip = format!("{} {}  ", abbreviation(chain), h.symbol());
        let remaining = total - i - 1;
        let reserve = if remaining > 0 {
            format!("+{remaining} ").len()
        } else {
            0
        };
        if used + chip.chars().count() + reserve > budget {
            spans.push(Span::raw(format!("+{} ", total - i)));
            break;
        }
        used += chip.chars().count();
        spans.push(Span::styled(chip, Style::default().fg(h.color())));
    }
    if total == 0 {
        spans.push(Span::raw("Waiting for chains"));
    }
    spans.push(Span::styled(hint, Style::default().fg(Color::Cyan)));
    Line::from(spans)
}

pub(super) fn draw(frame: &mut Frame, portfolio: &Portfolio, view: &mut View) {
    let screen = frame.area();
    if screen.width < 40 || screen.height < 12 {
        return;
    }
    let area = if screen.width < 90 {
        screen
    } else {
        Rect::new(
            screen.x + 2,
            screen.y + 1,
            screen.width.saturating_sub(4),
            screen.height.saturating_sub(2),
        )
    };
    frame.render_widget(Clear, area);
    let issues = Issues::collect(portfolio);
    let title = if issues.count() == 0 {
        " chain status · live ".into()
    } else {
        format!(" chain status · live · {} issues ", issues.count())
    };
    let block = Block::bordered()
        .title(title)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let table_height = (portfolio.chains.len() as u16 + 1)
        .min(inner.height.saturating_sub(3) / 2)
        .max(3);
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(table_height),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .split(inner);
    let legend = Line::from(vec![
        Span::styled("● current  ", Style::default().fg(Color::LightGreen)),
        Span::styled("↻ refreshing  ", Style::default().fg(Color::Yellow)),
        Span::styled("! failed/stale  ", Style::default().fg(Color::LightRed)),
        Span::styled("… waiting  ‖ paused", Style::default().fg(Color::DarkGray)),
    ]);
    frame.render_widget(Paragraph::new(legend), chunks[0]);
    if portfolio.chains.is_empty() {
        frame.render_widget(Paragraph::new("No live chains configured."), chunks[1]);
        frame.render_widget(
            Paragraph::new(issues.details(None).join("\n"))
                .wrap(Wrap { trim: false })
                .scroll((view.status_details_scroll, 0)),
            chunks[2],
        );
    } else {
        let selected = view
            .status_table
            .selected()
            .unwrap_or(0)
            .min(portfolio.chains.len() - 1);
        view.status_table.select(Some(selected));
        let now = Timestamp::now();
        let compact = inner.width < 90;
        let rows = portfolio.chains.iter().map(|(chain, status)| {
            let h = health(portfolio, chain, status);
            Row::new(vec![
                Cell::from(if compact {
                    abbreviation(chain)
                } else {
                    chain.clone()
                }),
                Cell::from(if compact {
                    h.symbol().into()
                } else {
                    format!("{} {}", h.symbol(), h.label())
                })
                .style(Style::default().fg(h.color())),
                Cell::from(match issues.chain_count(chain) {
                    0 => "—".into(),
                    n => n.to_string(),
                })
                .style(Style::default().fg(if issues.chain_count(chain) > 0 {
                    Color::Yellow
                } else {
                    Color::DarkGray
                })),
                Cell::from(cursor_value(chain, status.cursor)),
                Cell::from(balances(portfolio, chain, status)),
                Cell::from(cursor_value(chain, status.next_refresh_cursor)),
                Cell::from(age(status, now)),
            ])
        });
        let constraints = if compact {
            vec![
                Constraint::Length(6),
                Constraint::Length(1),
                Constraint::Length(3),
                Constraint::Length(11),
                Constraint::Length(12),
                Constraint::Length(11),
                Constraint::Length(6),
            ]
        } else {
            vec![
                Constraint::Length(11),
                Constraint::Length(12),
                Constraint::Length(6),
                Constraint::Fill(1),
                Constraint::Fill(1),
                Constraint::Fill(1),
                Constraint::Length(8),
            ]
        };
        let table = Table::new(rows, constraints)
            .header(
                Row::new(if compact {
                    ["chain", "", "!", "head", "balances", "next", "age"]
                } else {
                    [
                        "chain", "status", "issues", "head", "balances", "next", "head age",
                    ]
                })
                .bold(),
            )
            .row_highlight_style(Style::default().bg(Color::DarkGray))
            .highlight_symbol("› ");
        frame.render_stateful_widget(table, chunks[1], &mut view.status_table);
        let (chain, status) = portfolio.chains.iter().nth(selected).unwrap();
        let sources: Vec<_> = portfolio
            .sources
            .values()
            .filter(|s| &s.chain == chain)
            .collect();
        let unpriced = sources
            .iter()
            .flat_map(|s| &s.positions)
            .filter(|p| p.accepted() && p.net_usd.is_none())
            .count();
        let oldest = sources
            .iter()
            .map(|s| s.fetched_at)
            .min()
            .map(|at| format!("{}s ago", (now - at).as_secs().max(0)))
            .unwrap_or_else(|| "not available".into());
        let mut details = vec![format!(
            "{chain} · {} · {unpriced} unpriced",
            health(portfolio, chain, status).label()
        )];
        if let Some(progress) = &status.progress {
            details.push(format!(
                "{} · {} requests completed · {} active · {} queued · {} retries · elapsed {}s · {}",
                progress.stage, progress.completed_requests, progress.active_requests,
                progress.waiting_requests, progress.retry_attempts, progress.elapsed_seconds, progress.budget_seconds.map(|seconds| format!("deadline {seconds}s")).unwrap_or_else(|| "learning baseline".into())
            ));
            if progress.quota_wait_seconds > 0 {
                details.push(format!(
                    "Waiting before next request: {}s.",
                    progress.quota_wait_seconds
                ));
            }
        }
        if !portfolio.collection.chain_active(chain) {
            details.push("Collection paused outside the selected scope; cached balances keep their original timestamps.".into());
        } else if let Some(wallet) = portfolio.collection.effective_scope().wallet {
            details.push(format!(
                "Refreshing wallet {wallet}; other wallets on this chain are paused."
            ));
        }
        let diagnostics = issues.details(Some(chain));
        if diagnostics.is_empty() {
            details.push("No issues.".into());
        } else {
            if status.refreshing {
                details.push("Refresh in progress; diagnostics below describe previous unsuccessful attempts.".into());
            }
            details.extend(diagnostics);
        }
        details.extend(issues.coverage_details(chain));
        details.extend([
            String::new(),
            format!(
                "{} {} {} · balances {} · next {} · head age {}",
                if uses_local_timer(chain) {
                    "Local timer"
                } else {
                    "Head"
                },
                cursor_unit(chain),
                cursor_value(chain, status.cursor),
                balances(portfolio, chain, status),
                cursor_value(chain, status.next_refresh_cursor),
                age(status, now)
            ),
            format!("Oldest source: {oldest} · {} sources", sources.len()),
        ]);
        if health(portfolio, chain, status) == Health::Stale {
            details.push(
                "Head passed the next refresh by at least one additional refresh interval.".into(),
            );
        }
        frame.render_widget(
            Paragraph::new(details.join("\n"))
                .wrap(Wrap { trim: false })
                .scroll((view.status_details_scroll, 0))
                .block(
                    Block::default()
                        .borders(Borders::TOP)
                        .title(" selected chain · PgUp/PgDn: details "),
                ),
            chunks[2],
        );
    }
    frame.render_widget(
        Paragraph::new(" ↑↓/jk: chain  PgUp/Dn: details  r: refresh  i/Esc/q: close  Ctrl+C: quit")
            .style(Style::default().fg(Color::DarkGray)),
        chunks[3],
    );
}
