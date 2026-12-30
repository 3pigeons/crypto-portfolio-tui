//! Summary and source information for the selected live position.
use super::{DETAILS_PAGE_ROWS, cursor_unit, issues::elide, money, panel, position_color, short};
use crate::model::{Portfolio, Position, SourceSnapshot, TokenTrust};
use jiff::Timestamp;
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Padding, Paragraph, Wrap},
};
use rust_decimal::Decimal;

const SOURCE_COLUMN_MIN_WIDTH: u16 = 100;
const LABEL: Style = Style::new().fg(Color::Cyan);

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    portfolio: &Portfolio,
    source: &SourceSnapshot,
    position: &Position,
    focused: bool,
    scroll: &mut u16,
) {
    let footer = if focused {
        " ↑↓: scroll · Enter/Esc/Tab: back "
    } else if *scroll == 0 {
        " Enter: focus · PgDn: full details "
    } else {
        " Enter: focus · PgUp/PgDn: scroll "
    };
    let title = if *scroll == 0 {
        " details · overview "
    } else {
        " details · accounting and source "
    };
    let block = panel(title.into(), focused)
        .padding(Padding::horizontal(1))
        .title_bottom(Line::styled(footer, Style::new().fg(Color::DarkGray)).right_aligned());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if *scroll == 0 {
        draw_summary(frame, inner, portfolio, source, position);
    } else {
        let (body, notes) = if focused {
            let [header, body] =
                Layout::vertical([Constraint::Length(2), Constraint::Fill(1)]).areas(inner);
            draw_heading(frame, header, portfolio, source, position);
            (body, focused_fields(portfolio, source, position))
        } else {
            (
                inner,
                vec![Line::styled(position.name.as_str(), LABEL.bold())],
            )
        };
        let offset = draw_notes(
            frame,
            body,
            source,
            position,
            notes,
            focused,
            scroll.saturating_sub(DETAILS_PAGE_ROWS),
        );
        if focused {
            *scroll = DETAILS_PAGE_ROWS.saturating_add(offset);
        }
    }
}

fn draw_heading(
    frame: &mut Frame,
    area: Rect,
    portfolio: &Portfolio,
    source: &SourceSnapshot,
    position: &Position,
) {
    let warning = valuation_warning(position);
    let value = grouped_money(position.net_usd);
    let value_width = (Line::raw(&value)
        .width()
        .max(warning.as_ref().map_or(0, |text| Line::raw(text).width()))
        .min(usize::from(area.width / 2))) as u16;
    let [name, valuation] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(value_width)]).areas(area);
    let title = format!("{} · {}", position.name, source.source);
    let title_width = usize::from(name.width.saturating_sub(3));
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::styled(
                    "■ ",
                    Style::new().fg(position_color(portfolio, source, position)),
                ),
                Span::styled(elide(&title, title_width), Style::new().bold()),
            ]),
            Line::raw(elide(
                &source.label,
                usize::from(name.width.saturating_sub(1)),
            ))
            .dim(),
        ]),
        name,
    );
    let value_style = if warning.is_some() {
        Style::new().fg(Color::Yellow).bold()
    } else if position.net_usd.is_some_and(|net| net < Decimal::ZERO) {
        Style::new().fg(Color::LightRed).bold()
    } else {
        Style::new().bold()
    };
    let mut value_lines = vec![Line::styled(value, value_style)];
    if let Some(warning) = warning {
        value_lines.push(Line::styled(
            elide(&warning, usize::from(valuation.width)),
            Style::new().fg(Color::Yellow),
        ));
    }
    frame.render_widget(Paragraph::new(value_lines).right_aligned(), valuation);
}

fn draw_summary(
    frame: &mut Frame,
    area: Rect,
    portfolio: &Portfolio,
    source: &SourceSnapshot,
    position: &Position,
) {
    let [header, body] = Layout::vertical([Constraint::Length(2), Constraint::Fill(1)]).areas(area);
    draw_heading(frame, header, portfolio, source, position);
    let (heading, primary, secondary) = position_summary(source, position);
    let (provider, freshness, identity) = source_summary(portfolio, source, position);
    if area.width >= SOURCE_COLUMN_MIN_WIDTH {
        let [balance, data] =
            Layout::horizontal([Constraint::Percentage(59), Constraint::Fill(1)]).areas(body);
        frame.render_widget(
            Paragraph::new(vec![
                Line::default(),
                Line::styled(heading, LABEL),
                Line::raw(primary).bold(),
                Line::raw(secondary),
            ]),
            balance,
        );
        let divider = Block::new()
            .borders(Borders::LEFT)
            .border_style(Style::new().fg(Color::DarkGray))
            .padding(Padding::left(2));
        frame.render_widget(
            Paragraph::new(vec![
                Line::default(),
                Line::styled("Source", LABEL),
                Line::raw(provider),
                Line::raw(format!("{freshness}{identity}")),
            ])
            .block(divider),
            data,
        );
    } else {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(vec![
                    Span::styled(format!("{heading}  "), LABEL),
                    Span::raw(primary),
                ]),
                Line::raw(secondary),
                Line::from(vec![Span::styled("Source  ", LABEL), Span::raw(provider)]),
                Line::raw(format!("{freshness}{identity}")),
            ]),
            body,
        );
    }
}

fn valuation_warning(position: &Position) -> Option<String> {
    if position.ignored {
        Some("Ignored · excluded from totals".into())
    } else if position.trust == Some(TokenTrust::Suspicious) {
        Some("Suspicious token · excluded".into())
    } else if position.trust == Some(TokenTrust::Unverified) {
        Some("Unverified token · excluded".into())
    } else if let Some(error) = &position.valuation_error {
        Some(error.clone())
    } else {
        position
            .net_usd
            .is_none()
            .then(|| "Price unavailable".into())
    }
}

fn position_summary(
    source: &SourceSnapshot,
    position: &Position,
) -> (&'static str, String, String) {
    if source.is_wallet() {
        let amount = position.amount.map_or_else(
            || "Balance unavailable".into(),
            |amount| {
                format!(
                    "{} {}",
                    grouped_number(&amount.normalize().to_string()),
                    position.name
                )
            },
        );
        let reserved = position
            .reserved_amount
            .map_or_else(String::new, |reserved| {
                format!(
                    "Includes {} {} reserved for open orders.",
                    grouped_number(&reserved.normalize().to_string()),
                    position.name
                )
            });
        return ("Balance", amount, reserved);
    }

    let assets = if position.ltv.is_some() {
        "Assets / collateral"
    } else {
        "Assets"
    };
    let primary = match (position.assets_usd, position.debt_usd) {
        (None, None) => "Net value".into(),
        (assets_usd, _) => format!("{assets} {}", grouped_money(assets_usd)),
    };
    let debt = match position.ltv {
        Some(ltv) => format!(
            "Debt {}  ·  LTV {:.1}%",
            grouped_money(position.debt_usd),
            ltv * Decimal::ONE_HUNDRED
        ),
        None => position.debt_usd.map_or_else(String::new, |debt| {
            format!("Debt {}", grouped_money(Some(debt)))
        }),
    };
    ("Valuation", primary, debt)
}

fn source_summary(
    portfolio: &Portfolio,
    source: &SourceSnapshot,
    position: &Position,
) -> (String, String, String) {
    let provider = match source.chain.as_str() {
        "lighter" => "Lighter Core REST API".into(),
        "hyperliquid" => "HyperCore Info API".into(),
        _ => format!("{} · {}", source.chain, source.source),
    };
    let seconds = (Timestamp::now() - source.fetched_at).as_secs().max(0);
    let scope = portfolio.collection.effective_scope(&source.chain);
    let age = if scope.matches(&source.chain, &source.wallet) {
        format!("Fetched {seconds}s ago")
    } else {
        format!("Cached · fetched {seconds}s ago")
    };
    let identity = if let Some(cursor) = source.state_cursor {
        format!(" · state {} {cursor}", cursor_unit(&source.chain))
    } else {
        position
            .accounts
            .first()
            .map_or_else(String::new, |account| {
                if source.chain == "lighter" && account.bytes().all(|byte| byte.is_ascii_digit()) {
                    format!(" · Account #{account}")
                } else if position.mint.as_ref() == Some(account) {
                    format!(" · Token {}", short(account))
                } else {
                    format!(" · Account {}", short(account))
                }
            })
    };
    (provider, age, identity)
}

fn focused_fields(
    portfolio: &Portfolio,
    source: &SourceSnapshot,
    position: &Position,
) -> Vec<Line<'static>> {
    let (heading, primary, secondary) = position_summary(source, position);
    let mut fields = vec![detail_field(heading, primary)];
    if let Some(price) = position.price_usd {
        let mut quote = format!("${}", grouped_number(&price.normalize().to_string()));
        if let Some(price_source) = &position.price_source {
            quote.push_str(" · ");
            quote.push_str(price_source);
        }
        fields.push(detail_field("Quote", quote));
    }
    let (provider, freshness, state) = source_summary(portfolio, source, position);
    fields.push(detail_field(
        "Source",
        format!("{provider} · {freshness}{state}"),
    ));
    if let Some(mint) = &position.mint {
        let token = position
            .trust
            .map_or_else(|| mint.clone(), |trust| format!("{mint} · {trust:?}"));
        fields.push(detail_field("Token ID", token));
    }
    if !secondary.is_empty() {
        fields.push(detail_field("", secondary));
    }
    fields.push(Line::default());
    fields
}

fn detail_field(label: &'static str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<10}"), LABEL),
        Span::raw(value),
    ])
}

fn draw_notes<'a>(
    frame: &mut Frame,
    area: Rect,
    source: &'a SourceSnapshot,
    position: &'a Position,
    mut notes: Vec<Line<'a>>,
    focused: bool,
    mut offset: u16,
) -> u16 {
    if !position.details.is_empty() {
        notes.push(Line::styled("Accounting notes", LABEL));
        notes.extend(position.details.lines().map(Line::raw));
    }
    if let Some(error) = &position.valuation_error {
        notes.push(Line::styled(error.as_str(), Style::new().fg(Color::Yellow)));
    }
    notes.push(Line::styled("Source provenance", LABEL));
    notes.extend(source.freshness.lines().map(Line::raw));
    notes.push(Line::raw(format!("Fetched at {}", source.fetched_at)));
    if !focused && let Some(mint) = &position.mint {
        notes.push(Line::raw(format!("Token ID {mint}")));
    }
    for account in &position.accounts {
        if position.mint.as_ref() != Some(account) {
            notes.push(Line::raw(format!("Account {account}")));
        }
    }
    let paragraph = Paragraph::new(notes).wrap(Wrap { trim: false });
    if offset != 0 {
        let last_page = paragraph
            .line_count(area.width)
            .saturating_sub(usize::from(area.height));
        offset = offset.min(u16::try_from(last_page).unwrap_or(u16::MAX));
    }
    frame.render_widget(paragraph.scroll((offset, 0)), area);
    offset
}

fn grouped_money(value: Option<Decimal>) -> String {
    let formatted = money(value);
    match formatted.strip_prefix('$') {
        Some(number) => format!("${}", grouped_number(number)),
        None => formatted,
    }
}

fn grouped_number(number: &str) -> String {
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let digits = whole.trim_start_matches('-');
    let mut grouped = if whole.starts_with('-') {
        "-".into()
    } else {
        String::new()
    };
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if !fraction.is_empty() {
        grouped.push('.');
        grouped.push_str(fraction);
    }
    grouped
}
