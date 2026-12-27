//! Portfolio layout and rendering; interaction state and legend have their own modules.
pub mod activity;
pub mod chain_status;
pub mod historical;
mod issues;
mod legend;
pub mod live_chart;
mod thru_easter_egg;
mod view;

use crate::{
    config::{ChartConfig, TokenFilter},
    model::{Portfolio, Position, SourceSnapshot, TokenTrust, asset_key},
};
use jiff::Timestamp;
use legend::draw_chart_and_legend;
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, Wrap},
};
use rust_decimal::Decimal;
pub use thru_easter_egg::ThruEasterEgg;
pub use view::{Focus, LegendGroupSelection, View};

pub fn money(value: Option<Decimal>) -> String {
    value
        .map(|v| format!("${:.2}", v.round_dp(2)))
        .unwrap_or_else(|| "unpriced".into())
}

pub fn hidden(position: &Position, filter: &TokenFilter) -> bool {
    if position.ignored {
        return true;
    }
    if position
        .mint
        .as_ref()
        .is_some_and(|mint| filter.include.contains(mint))
    {
        return false;
    }
    !position.accepted()
        || position
            .net_usd
            .is_none_or(|v| v.abs() < filter.min_display_usd)
}

// Betanet deliberately has no USD quotes. Keep accepted native/configured
// balances visible while preserving spam/ignore filtering and mainnet rules.
fn wallet_hidden(source: &SourceSnapshot, position: &Position, filter: &TokenFilter) -> bool {
    if source.chain == "thru"
        && position.accepted()
        && position.net_usd.is_none()
        && position.amount.is_some_and(|amount| amount > Decimal::ZERO)
    {
        return false;
    }
    hidden(position, filter)
}

fn rows<'a>(
    portfolio: &'a Portfolio,
    view: &View,
    filter: &TokenFilter,
    source: &str,
) -> Vec<(&'a SourceSnapshot, &'a Position)> {
    let mut rows: Vec<_> = portfolio
        .sources
        .values()
        .filter(|s| {
            (if source == "Wallet" {
                s.is_wallet()
            } else {
                !s.is_wallet()
            }) && view.matches(s)
        })
        .flat_map(|s| {
            s.positions
                .iter()
                .filter(move |p| {
                    source != "Wallet" || view.show_hidden || !wallet_hidden(s, p, filter)
                })
                .map(move |p| (s, p))
        })
        .collect();
    rows.sort_by(|(sa, a), (sb, b)| {
        b.net_usd
            .cmp(&a.net_usd)
            .then_with(|| sa.wallet.cmp(&sb.wallet))
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

fn panel(title: String, focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(Style::default().fg(if focused {
            Color::Cyan
        } else {
            Color::DarkGray
        }))
}

pub fn draw(
    frame: &mut Frame,
    portfolio: &Portfolio,
    view: &mut View,
    filter: &TokenFilter,
    chart: &ChartConfig,
    demo: bool,
) {
    if view.historical.enabled {
        historical::draw(
            frame,
            &mut view.historical,
            &mut view.activity,
            chart.others_below_percent,
        );
    } else {
        draw_live(frame, portfolio, view, filter, chart, demo);
    }
    if view.status_open && !view.historical.enabled {
        chain_status::draw(frame, portfolio, view);
    }
    if let Some(notice) = view.visible_snapshot_notice() {
        let area = frame.area();
        let height = 3.min(area.height.saturating_sub(1));
        let popup = Rect::new(
            area.x,
            area.bottom().saturating_sub(height + 1),
            area.width,
            height,
        );
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(notice.message.as_str())
                .wrap(Wrap { trim: false })
                .style(Style::default().fg(if notice.warning {
                    Color::Yellow
                } else {
                    Color::LightGreen
                }))
                .block(Block::default().borders(Borders::TOP).title(" snapshot ")),
            popup,
        );
    }
}

fn draw_live(
    frame: &mut Frame,
    portfolio: &Portfolio,
    view: &mut View,
    filter: &TokenFilter,
    chart: &ChartConfig,
    demo: bool,
) {
    if frame.area().width < 70 || frame.area().height < 23 {
        frame.render_widget(
            Paragraph::new(
                "crypto-portfolio-tui\nResize to at least 70 × 23.\nq: quit   r: refresh",
            )
            .block(Block::bordered()),
            frame.area(),
        );
        return;
    }
    // Selection only changes the details content, never the table viewports.
    // Share the remaining height so protocol positions retain an overview.
    let chunks = Layout::vertical([
        Constraint::Length(4),
        Constraint::Fill(1),
        Constraint::Fill(1),
        Constraint::Length(6),
        Constraint::Length(2),
        Constraint::Length(1),
    ])
    .split(frame.area());
    let top = Layout::horizontal([Constraint::Percentage(58), Constraint::Percentage(42)])
        .split(chunks[1]);
    let hidden_count = portfolio
        .sources
        .values()
        .filter(|s| s.is_wallet() && view.matches(s))
        .flat_map(|s| s.positions.iter().map(move |p| (s, p)))
        .filter(|(s, p)| wallet_hidden(s, p, filter))
        .count();
    let excluded = portfolio
        .sources
        .values()
        .flat_map(|s| &s.positions)
        .filter(|p| p.ignored)
        .count();
    let total = money(if portfolio.sources.is_empty() {
        None
    } else {
        Some(portfolio.total())
    });
    let view_total: Decimal = portfolio
        .sources
        .values()
        .filter(|s| view.matches(s))
        .flat_map(|s| &s.positions)
        .filter(|p| p.accepted())
        .filter_map(|p| p.net_usd)
        .sum();
    let busy = portfolio
        .chains
        .iter()
        .any(|(chain, status)| status.refreshing && portfolio.collection.chain_active(chain));
    let badge = if busy {
        "REFRESHING"
    } else if portfolio.incomplete() {
        "PARTIAL"
    } else {
        "LIVE"
    };
    let mut header = vec![
        Line::from(vec![
            Span::styled(
                format!(" {}  ", if demo { "DEMO" } else { badge }),
                Style::default()
                    .fg(if demo || portfolio.incomplete() {
                        Color::Yellow
                    } else {
                        Color::LightGreen
                    })
                    .bold(),
            ),
            Span::styled(
                format!(
                    "All-chain priced net worth {total}{}",
                    if portfolio.collection.has_paused() {
                        " · includes paused data"
                    } else {
                        ""
                    }
                ),
                Style::default().bold(),
            ),
            Span::raw(format!("    view {}", money(Some(view_total)))),
        ]),
        Line::from(format!(
            " chain: {}   wallet: {}   {} unpriced · {} unverified · {} hidden · {} ignored",
            view.chain.as_deref().unwrap_or("all"),
            view.wallet
                .as_ref()
                .map(|w| short(w))
                .unwrap_or_else(|| "all".into()),
            portfolio.unpriced(),
            portfolio.unverified(),
            hidden_count,
            excluded
        )),
    ];
    header.push(chain_status::header_line(
        portfolio,
        view.chain.as_deref(),
        chunks[0].width,
    ));
    let mut header_block = Block::default()
        .borders(Borders::BOTTOM)
        .title_bottom(" crypto-portfolio-tui ");
    if view.chain.as_deref() == Some("thru")
        && let Some(greeting) = view
            .thru_easter_egg
            .header_title(chunks[0].width.saturating_sub(26))
    {
        header_block = header_block.title_bottom(greeting.right_aligned());
    }
    frame.render_widget(Paragraph::new(header).block(header_block), chunks[0]);

    let wallet_rows = rows(portfolio, view, filter, "Wallet");
    if view
        .wallet_table
        .selected()
        .is_some_and(|i| i >= wallet_rows.len())
    {
        view.wallet_table.select(None);
    }
    let table_rows = wallet_rows.iter().map(|(s, p)| {
        let status = if p.ignored {
            "ignored"
        } else if p.trust == Some(TokenTrust::Unverified) {
            "unverified"
        } else if p.trust == Some(TokenTrust::Suspicious) {
            "suspicious"
        } else if p.net_usd.is_none() {
            "unpriced"
        } else {
            ""
        };
        Row::new(vec![
            Cell::from(format!("{}/{}", s.chain, s.label)),
            Cell::from(Span::styled(
                format!("■ {}", p.name),
                Style::default().fg(position_color(portfolio, s, p)),
            )),
            Cell::from(
                p.amount
                    .map(|a| a.round_dp(6).normalize().to_string())
                    .unwrap_or_default(),
            ),
            Cell::from(if status.is_empty() {
                money(p.net_usd)
            } else {
                status.into()
            }),
        ])
        .style(Style::default().fg(if p.ignored || p.net_usd.is_none() {
            Color::DarkGray
        } else {
            Color::LightGreen
        }))
    });
    let table = Table::new(
        table_rows,
        [
            Constraint::Percentage(18),
            Constraint::Percentage(25),
            Constraint::Percentage(28),
            Constraint::Percentage(29),
        ],
    )
    .header(Row::new(["chain/wallet", "asset", "balance", "USD"]).bold())
    .block(panel(
        format!(
            " wallet assets · {} shown · {} hidden ",
            wallet_rows.len(),
            hidden_count
        ),
        view.focus == Focus::Wallet,
    ))
    .row_highlight_style(Style::default().bg(Color::DarkGray).fg(Color::White))
    .highlight_symbol("› ");
    frame.render_stateful_widget(table, top[0], &mut view.wallet_table);
    frame.render_widget(
        live_chart::StackedHistory {
            portfolio,
            others_below_percent: chart.others_below_percent,
            focused: view.focus == Focus::Chart,
            scope: live_chart::HistoryScope {
                chain: view.chain.as_deref(),
                wallet: view.wallet.as_deref(),
            },
        },
        top[1],
    );

    let protocol_rows = rows(portfolio, view, filter, "Protocol");
    if view
        .protocol_table
        .selected()
        .is_some_and(|i| i >= protocol_rows.len())
    {
        view.protocol_table.select(None);
    }
    let table = Table::new(
        protocol_rows.iter().map(|(s, p)| {
            let ltv = p
                .ltv
                .map(|v| format!("{:.1}%", v * Decimal::ONE_HUNDRED))
                .unwrap_or_else(|| "—".into());
            let risk = p
                .ltv
                .zip(p.liquidation_ltv)
                .is_some_and(|(ltv, limit)| ltv >= limit * Decimal::new(9, 1));
            Row::new(vec![
                Cell::from(format!("{}/{}", s.chain, s.label)),
                Cell::from(Span::styled(
                    format!("■ {}/{}", s.source, p.name),
                    Style::default().fg(position_color(portfolio, s, p)),
                )),
                Cell::from(money(p.assets_usd)),
                Cell::from(money(p.debt_usd)),
                Cell::from(money(p.net_usd)),
                Cell::from(ltv),
            ])
            .style(Style::default().fg(if risk {
                Color::LightRed
            } else {
                Color::LightMagenta
            }))
        }),
        [
            Constraint::Percentage(15),
            Constraint::Percentage(33),
            Constraint::Percentage(14),
            Constraint::Percentage(14),
            Constraint::Percentage(14),
            Constraint::Percentage(10),
        ],
    )
    .header(
        Row::new([
            "chain/wallet",
            "protocol/type",
            "assets / collateral",
            "debt",
            "net USD",
            "LTV",
        ])
        .bold(),
    )
    .block(panel(
        format!(
            " protocol positions · {} total · assets − debt ",
            protocol_rows.len()
        ),
        view.focus == Focus::Protocol,
    ))
    .row_highlight_style(Style::default().bg(Color::DarkGray).fg(Color::White))
    .highlight_symbol("› ");
    frame.render_stateful_widget(table, chunks[2], &mut view.protocol_table);

    let selected = match view.focus {
        Focus::Wallet => view
            .wallet_table
            .selected()
            .and_then(|i| wallet_rows.get(i)),
        Focus::Protocol => view
            .protocol_table
            .selected()
            .and_then(|i| protocol_rows.get(i)),
        Focus::Chart => None,
    };
    let details = if let Some((source, p)) = selected {
        let account = p.accounts.first().map_or_else(String::new, |address| {
            let extra = if p.accounts.len() > 1 {
                format!(" (+{})", p.accounts.len() - 1)
            } else {
                String::new()
            };
            format!(" · account {address}{extra}")
        });
        format!(
            "{} · {} · {} · state {} · fetched {}s ago{}{}\n{}\n{}",
            source.chain,
            source.label,
            source.source,
            source
                .state_cursor
                .map(|s| format!("{} {s}", cursor_unit(&source.chain)))
                .unwrap_or_else(|| "indexed API (separate)".into()),
            (Timestamp::now() - source.fetched_at).as_secs().max(0),
            account,
            if portfolio
                .collection
                .effective_scope(&source.chain)
                .matches(&source.chain, &source.wallet)
            {
                ""
            } else {
                " · paused / cached"
            },
            p.details,
            source.freshness
        )
    } else if view.focus == Focus::Chart {
        "Chart focused · Enter: full legend · ↑↓: browse legend · Tab/Shift+Tab: next/previous panel\nEach bar shows the selected chain and wallet at one refresh. Colors stay assigned to the same assets.\nThe full legend shows complete names and latest USD values; PgUp/PgDn scrolls it.\nSmall holdings follow the configured Others threshold within the selected portfolio.".into()
    } else {
        "Select a row with ↑/↓ to inspect its token, verification, and data freshness.\nSolana uses RPC + Jupiter/NAV; EVM chains use RPC + DefiLlama; HyperCore and Lighter use their public APIs. Thru betanet uses gRPC and stays unpriced.\nUnverified wallet tokens are excluded; h reveals them.\nDust filtering affects display only. Chart follows the selected chain and wallet once per refresh.".into()
    };
    frame.render_widget(
        Paragraph::new(details)
            .wrap(Wrap { trim: false })
            .scroll((view.details_scroll, 0))
            .block(panel(" details · PgUp/PgDn to scroll ".into(), false)),
        chunks[3],
    );
    let status = issues::Issues::collect(portfolio).summary(chunks[4].width);
    frame.render_widget(
        Paragraph::new(status).block(Block::default().borders(Borders::TOP)),
        chunks[4],
    );
    frame.render_widget(
        Paragraph::new(
            " i: status  s: snapshot  t: history  Tab: panel  ↑↓: select  PgUp/Dn: details  c: chain  w: wallet  h: hidden  r: refresh  q: quit",
        )
        .style(Style::default().fg(Color::DarkGray)),
        chunks[5],
    );
    if view.legend_open {
        let comparison_area = Rect::new(
            chunks[1].x,
            chunks[1].y,
            chunks[1].width,
            chunks[2].bottom() - chunks[1].y,
        );
        draw_chart_and_legend(frame, portfolio, view, chart, comparison_area, chunks[3]);
    }
}

fn short(address: &str) -> String {
    let chars: Vec<_> = address.chars().collect();
    if chars.len() > 12 {
        format!(
            "{}…{}",
            chars[..6].iter().collect::<String>(),
            chars[chars.len() - 4..].iter().collect::<String>()
        )
    } else {
        address.into()
    }
}

fn cursor_unit(chain: &str) -> &str {
    match chain {
        "solana" | "thru" => "slot",
        "lighter" | "bitcoin" => "UTC",
        "ethereum" | "arbitrum" | "avalanche" | "base" | "monad" | "bsc" | "robinhood"
        | "hyperliquid" => "block",
        _ => "cursor",
    }
}

fn position_color(portfolio: &Portfolio, source: &SourceSnapshot, position: &Position) -> Color {
    portfolio
        .asset_series
        .get(&asset_key(source, position))
        .map(|series| live_chart::asset_color(series.color_index))
        .unwrap_or(Color::DarkGray)
}
