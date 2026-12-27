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
fn uses_local_timer(chain: &str) -> bool {
    matches!(chain, "lighter" | "bitcoin")
}
fn duration_label(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m {}s", seconds / 60, seconds % 60),
        3600..=86399 => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
        _ => format!("{}d {}h", seconds / 86400, seconds / 3600 % 24),
    }
}

fn ago(at: Timestamp, now: Timestamp) -> String {
    format!("{} ago", duration_label((now - at).as_secs().max(0) as u64))
}

fn balance_age(oldest: Option<Timestamp>, now: Timestamp) -> String {
    oldest.map_or_else(|| "No data".into(), |at| ago(at, now))
}

fn next_refresh(chain: &str, status: &ChainStatus, health: Health, now: Timestamp) -> String {
    if health == Health::Paused {
        return "Paused".into();
    }
    if status.refreshing {
        return "Refreshing".into();
    }
    let Some(head) = status.cursor else {
        return "Waiting".into();
    };
    let retry = health == Health::Failed;
    let cursor = if uses_local_timer(chain) {
        now.as_second().max(0) as u64
    } else {
        head
    };
    let remaining = status
        .next_refresh_cursor
        .map_or(0, |next| next.saturating_sub(cursor));
    if remaining == 0 {
        return if retry { "Retry due" } else { "Due" }.into();
    }
    let interval = if uses_local_timer(chain) {
        duration_label(remaining)
    } else {
        let unit = cursor_unit(chain);
        format!(
            "{remaining} {unit}{}",
            if remaining == 1 { "" } else { "s" }
        )
    };
    if retry {
        format!("Retry in {interval}")
    } else {
        format!("In {interval}")
    }
}

pub fn header_line(portfolio: &Portfolio, selected: Option<&str>, width: u16) -> Line<'static> {
    if let Some((chain, status)) = selected.and_then(|chain| portfolio.chains.get_key_value(chain))
    {
        let h = health(portfolio, chain, status);
        let now = Timestamp::now();
        let oldest = portfolio
            .sources
            .values()
            .filter(|source| &source.chain == chain)
            .map(|source| source.fetched_at)
            .min();
        let head = status
            .cursor
            .filter(|_| !uses_local_timer(chain))
            .map(|cursor| format!("head {} {cursor} · ", cursor_unit(chain)))
            .unwrap_or_default();
        let data = oldest.map_or_else(|| "No data".into(), |at| format!("data {}", ago(at, now)));
        return Line::from(vec![
            Span::styled(
                format!(" {} {} ", chain, h.symbol()),
                Style::default().fg(h.color()),
            ),
            Span::raw(format!(
                "{head}{data} · {} · i: status",
                next_refresh(chain, status, h, now)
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
        let mut oldest_by_chain = std::collections::BTreeMap::new();
        for source in portfolio.sources.values() {
            let oldest = oldest_by_chain
                .entry(source.chain.as_str())
                .or_insert(source.fetched_at);
            *oldest = (*oldest).min(source.fetched_at);
        }
        let rows = portfolio.chains.iter().map(|(chain, status)| {
            let h = health(portfolio, chain, status);
            let issue_count = issues.chain_count(chain);
            let mut cells = vec![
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
                Cell::from(if issue_count == 0 {
                    "—".into()
                } else {
                    issue_count.to_string()
                })
                .style(Style::default().fg(if issue_count == 0 {
                    Color::DarkGray
                } else {
                    Color::Yellow
                })),
                Cell::from(balance_age(
                    oldest_by_chain.get(chain.as_str()).copied(),
                    now,
                )),
                Cell::from(next_refresh(chain, status, h, now)),
            ];
            if !compact {
                cells.push(Cell::from(if uses_local_timer(chain) {
                    "—".into()
                } else {
                    status
                        .last_head_at
                        .map_or_else(|| "—".into(), |at| ago(at, now))
                }));
            }
            Row::new(cells)
        });
        let (constraints, headings) = if compact {
            (
                vec![
                    Constraint::Length(6),
                    Constraint::Length(1),
                    Constraint::Length(3),
                    Constraint::Length(12),
                    Constraint::Min(9),
                ],
                vec!["chain", "", "!", "data age", "next refresh"],
            )
        } else {
            (
                vec![
                    Constraint::Length(11),
                    Constraint::Length(12),
                    Constraint::Length(6),
                    Constraint::Length(15),
                    Constraint::Length(22),
                    Constraint::Length(14),
                ],
                vec![
                    "chain",
                    "status",
                    "issues",
                    "data age",
                    "next refresh",
                    "head seen",
                ],
            )
        };
        let table = Table::new(rows, constraints)
            .header(Row::new(headings).bold())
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
        let oldest = oldest_by_chain.get(chain.as_str()).copied();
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
        } else if let Some(wallet) = &portfolio.collection.effective_scope(chain).wallet {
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
        details.push(String::new());
        if !uses_local_timer(chain) {
            details.push(match status.cursor {
                Some(head) => {
                    let seen = status
                        .last_head_at
                        .map(|at| format!(" · seen {}", ago(at, now)))
                        .unwrap_or_default();
                    format!("Head {} {head}{seen}", cursor_unit(chain))
                }
                None => "Waiting for the first head observation".into(),
            });
        }
        details.push(format!(
            "{} · {} sources · {}",
            oldest.map_or_else(
                || "No balances collected yet".into(),
                |at| format!("Oldest balance data {}", ago(at, now))
            ),
            sources.len(),
            next_refresh(chain, status, health(portfolio, chain, status), now)
        ));
        if let Some(cursor) = status.snapshot_cursor {
            details.push(format!(
                "On-chain balances at {} {cursor}",
                cursor_unit(chain)
            ));
        } else if chain == "solana" && sources.iter().any(|source| source.source == "Wallet") {
            details.push("On-chain balances span multiple slots".into());
        }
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
