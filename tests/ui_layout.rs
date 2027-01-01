use crypto_portfolio_tui::{
    demo,
    model::{AssetComponent, Portfolio, TokenTrust},
    ui::{self, Focus, View},
};
use ratatui::{Terminal, backend::TestBackend};
use rust_decimal::Decimal;

fn many_positions() -> Portfolio {
    let mut portfolio = demo::portfolio();
    let source = portfolio
        .sources
        .get_mut("solana/DemoMainWallet/Kamino")
        .unwrap();
    source.source = "Demo".into();
    let template = source.positions[0].clone();
    source.positions = (0..20)
        .map(|index| {
            let mut position = template.clone();
            position.id = format!("position-{index:02}");
            position.name = format!("P{index:02}");
            position.details = (0..30)
                .map(|line| format!("Position {index:02} detail line {line:02}\n"))
                .collect();
            if index % 2 == 0 {
                position.components.push(AssetComponent {
                    mint: "DemoMint".into(),
                    symbol: "TEST".into(),
                    amount: Decimal::ONE,
                    kind: "principal".into(),
                    trust: TokenTrust::Verified,
                    price_usd: Some(Decimal::ONE),
                    price_slot: Some(300_000_020),
                    price_source: Some("DEMO".into()),
                    value_usd: Some(Decimal::ONE),
                });
            }
            position
        })
        .collect();
    portfolio
}

fn render(
    terminal: &mut Terminal<TestBackend>,
    portfolio: &Portfolio,
    view: &mut View,
) -> Vec<String> {
    terminal
        .draw(|frame| {
            ui::draw(
                frame,
                portfolio,
                view,
                &Default::default(),
                &Default::default(),
                true,
            )
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    buffer
        .content
        .chunks(buffer.area.width as usize)
        .map(|row| row.iter().map(|cell| cell.symbol()).collect())
        .collect()
}

#[test]
fn spot_details_split_at_wide_widths_and_stack_at_narrow_widths() {
    let mut portfolio = demo::portfolio();
    let mut spot = portfolio.sources["solana/DemoMainWallet/Wallet"].clone();
    spot.chain = "lighter".into();
    spot.label = "Demo Lighter wallet".into();
    spot.source = "Spot".into();
    spot.state_cursor = None;
    spot.freshness = "Lighter Core REST response interval".into();
    spot.positions.truncate(1);
    let position = &mut spot.positions[0];
    position.name = "LIT".into();
    position.mint = Some("lighter:2".into());
    position.accounts = vec!["192878".into()];
    position.amount = Some(Decimal::new(8609960167813, 8));
    position.reserved_amount = Some(Decimal::ZERO);
    position.net_usd = Some(Decimal::new(22542073, 2));
    position.details = "Perp-side margin is accounted for separately.".into();
    portfolio.sources.clear();
    portfolio
        .sources
        .insert("lighter/DemoMainWallet/Spot".into(), spot);

    for (width, height) in [(70, 23), (170, 42)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut view = View::default();
        view.wallet_table.select(Some(0));

        let lines = render(&mut terminal, &portfolio, &mut view);
        let top = lines
            .iter()
            .position(|line| line.contains("details ·"))
            .unwrap();
        let summary = &lines[top + 1..top + 7];
        assert!(summary[0].contains("LIT · Spot") && summary[0].contains("$225,420.73"));
        assert!(summary[1].contains("Demo Lighter wallet"));
        assert!(
            summary
                .iter()
                .any(|line| line.contains("86,099.60167813 LIT"))
        );
        assert!(
            summary
                .iter()
                .any(|line| line.contains("Includes 0 LIT reserved for open orders."))
        );
        assert!(
            summary
                .iter()
                .any(|line| line.contains("Fetched") && line.contains("Account #192878"))
        );
        assert!(!summary.iter().any(|line| line.contains("Perp-side margin")));
        let balance = summary
            .iter()
            .position(|line| line.contains("Balance"))
            .unwrap();
        let source = summary
            .iter()
            .position(|line| line.contains("Source"))
            .unwrap();
        if width == 170 {
            assert_eq!(balance, source);
            assert!(summary[balance].contains("Balance") && summary[balance].contains("│  Source"));
        } else {
            assert!(balance < source);
        }
        view.details_scroll = 4;
        let notes = render(&mut terminal, &portfolio, &mut view);
        assert!(
            notes[top..]
                .iter()
                .any(|line| line.contains("Perp-side margin"))
        );
        assert!(
            notes[top..]
                .iter()
                .any(|line| line.contains("REST response interval"))
        );
    }
}

#[test]
fn navigating_protocols_keeps_the_overview_and_selected_row_visible() {
    let portfolio = many_positions();
    for (width, height, minimum_visible) in [(70, 23, 1), (100, 30, 4), (160, 42, 10)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut view = View::default();
        let initial = render(&mut terminal, &portfolio, &mut view);
        let protocol_top = initial
            .iter()
            .position(|s| s.contains("protocol positions"))
            .unwrap();
        let details_top = initial
            .iter()
            .position(|s| s.contains("details ·"))
            .unwrap();
        let visible = initial.iter().filter(|s| s.contains("■ Demo/P")).count();
        assert!(
            visible >= minimum_visible,
            "Only {visible} positions at {width}×{height}"
        );
        assert!(initial[protocol_top].contains("20 total"));

        view.focus = Focus::Protocol;
        // Navigate beyond the viewport and wrap around, alternating positions
        // with and without components to reproduce the old layout collapse.
        for step in 0..22 {
            view.move_selection(true, &portfolio, &Default::default());
            let lines = render(&mut terminal, &portfolio, &mut view);
            assert!(lines[protocol_top].contains("protocol positions"));
            assert!(lines[details_top].contains("details ·"));
            assert_eq!(
                lines.iter().filter(|s| s.contains("■ Demo/P")).count(),
                visible
            );
            assert!(
                lines[protocol_top..details_top].iter().any(|s| {
                    s.contains('›') && s.contains(&format!("Demo/P{:02}", step % 20))
                })
            );
        }
        view.move_selection(false, &portfolio, &Default::default());
        view.move_selection(false, &portfolio, &Default::default());
        let lines = render(&mut terminal, &portfolio, &mut view);
        assert!(
            lines[protocol_top..details_top]
                .iter()
                .any(|s| s.contains('›') && s.contains("Demo/P19"))
        );

        view.details_scroll = 8;
        let scrolled = render(&mut terminal, &portfolio, &mut view);
        assert!(
            scrolled[details_top..]
                .iter()
                .any(|s| s.contains("detail line"))
        );
        assert_ne!(scrolled[details_top + 1], lines[details_top + 1]);
        assert!(scrolled[protocol_top].contains("protocol positions"));
    }
}

#[test]
fn full_legend_keeps_the_chart_visible_while_scrolling_and_restores_the_protocol_view() {
    let mut portfolio = many_positions();
    portfolio
        .sources
        .retain(|_, source| source.source == "Demo");
    for source in portfolio.sources.values_mut() {
        for (index, position) in source.positions.iter_mut().enumerate() {
            position.name = format!("Complete position {index:02} with a long descriptive name");
        }
    }
    portfolio.history.clear();
    portfolio.sample();
    let entries = ui::live_chart::legend_assets(&portfolio, Decimal::ONE, 60);
    assert_eq!(entries.len(), 20);
    assert_eq!(
        entries
            .iter()
            .map(|asset| asset.latest_usd)
            .sum::<Decimal>(),
        portfolio.total()
    );

    for (width, height) in [(70, 23), (100, 30), (160, 42)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut view = View {
            focus: Focus::Protocol,
            ..Default::default()
        };
        view.protocol_table.select(Some(12));
        let initial = render(&mut terminal, &portfolio, &mut view);
        let protocol_offset = view.protocol_table.offset();
        let legend_top = initial
            .iter()
            .position(|line| line.contains("wallet assets"))
            .unwrap();
        let details_top = initial
            .iter()
            .position(|line| line.contains("details ·"))
            .unwrap();
        view.legend_open = true;
        let mut first_chart = None;
        for entry in &entries {
            let lines = render(&mut terminal, &portfolio, &mut view);
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains("full chart legend · 20 assets"))
            );
            // Selected names are shown in full below the comparison, including
            // when the row's name column is narrow.
            assert!(lines.join("\n").contains(&entry.label));
            assert!(lines.iter().any(|line| line.contains("Esc/q: close")));
            assert!(!lines.iter().any(|line| line.contains("Enter: close")));
            assert!(lines.iter().any(|line| line.contains("$15000.00")));
            let buffer = terminal.backend().buffer();
            let chart_x = (1..width)
                .find(|x| buffer[(*x, legend_top as u16)].symbol() == "┌")
                .unwrap();
            assert!(lines[legend_top].contains("asset breakdown"));
            assert!(lines.iter().any(|line| line.contains("Latest $300000.00")));
            assert!(
                (legend_top as u16..details_top as u16).any(|y| {
                    (chart_x..width).any(|x| matches!(buffer[(x, y)].symbol(), "█" | "▀" | "▄"))
                }),
                "Chart bars must remain visible at {width}×{height}"
            );
            // Scrolling the legend must leave every graph cell unchanged.
            let chart_cells: Vec<_> = (legend_top as u16..details_top as u16)
                .flat_map(|y| (chart_x..width).map(move |x| buffer[(x, y)].clone()))
                .collect();
            if let Some(first) = &first_chart {
                assert_eq!(&chart_cells, first);
            } else {
                first_chart = Some(chart_cells);
            }
            let marker_y = (legend_top as u16 + 1..details_top as u16)
                .find(|y| buffer[(1, *y)].symbol() == "›")
                .unwrap();
            let marker = (1..chart_x)
                .map(|x| &buffer[(x, marker_y)])
                .find(|cell| cell.symbol() == "■")
                .unwrap();
            assert_eq!(marker.fg, ui::live_chart::asset_color(entry.color_index));
            view.legend_table.select_next();
        }
        view.legend_table.scroll_up_by(10);
        render(&mut terminal, &portfolio, &mut view);
        assert_eq!(view.legend_table.selected(), Some(10));
        view.legend_open = false;
        let restored = render(&mut terminal, &portfolio, &mut view);
        assert_eq!(view.protocol_table.selected(), Some(12));
        assert_eq!(view.protocol_table.offset(), protocol_offset);
        let protocol_top = initial
            .iter()
            .position(|line| line.contains("protocol positions"))
            .unwrap();
        assert_eq!(initial[protocol_top], restored[protocol_top]);
    }
}

#[test]
fn tab_focuses_the_chart_and_legend_navigation_preserves_both_table_selections() {
    let portfolio = many_positions();
    let mut terminal = Terminal::new(TestBackend::new(160, 42)).unwrap();
    let mut view = View::default();
    view.wallet_table.select(Some(0));
    view.protocol_table.select(Some(12));
    view.details_scroll = 8;
    view.cycle_focus(false);
    assert_eq!(view.focus, Focus::Chart);
    assert_eq!(view.details_scroll, 0);
    let lines = render(&mut terminal, &portfolio, &mut view);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("Chart focused · Enter: full legend"))
    );
    let chart_top = lines
        .iter()
        .position(|line| line.contains("asset breakdown"))
        .unwrap() as u16;
    let buffer = terminal.backend().buffer();
    let chart_corner = (1..160)
        .map(|x| &buffer[(x, chart_top)])
        .find(|cell| cell.symbol() == "┌")
        .unwrap();
    assert_eq!(chart_corner.fg, ratatui::style::Color::Cyan);

    view.move_selection(true, &portfolio, &Default::default());
    assert!(view.legend_open);
    assert_eq!(view.legend_table.selected(), Some(0));
    render(&mut terminal, &portfolio, &mut view);
    assert_eq!(view.wallet_table.selected(), Some(0));
    assert_eq!(view.protocol_table.selected(), Some(12));

    view.legend_open = false;
    view.cycle_focus(false);
    assert_eq!(view.focus, Focus::Protocol);
    view.cycle_focus(false);
    assert_eq!(view.focus, Focus::Wallet);
    view.cycle_focus(true);
    assert_eq!(view.focus, Focus::Protocol);
    view.cycle_focus(true);
    assert_eq!(view.focus, Focus::Chart);
    view.cycle_focus(true);
    assert_eq!(view.focus, Focus::Wallet);
}

#[test]
fn others_expands_and_collapses_inline_without_changing_the_graph() {
    let mut portfolio = many_positions();
    portfolio
        .sources
        .retain(|_, source| source.source == "Demo");
    let source = portfolio.sources.values_mut().next().unwrap();
    source.positions.truncate(7);
    for (position, value) in source
        .positions
        .iter_mut()
        .zip([9850, 100, 5000, 50, 10, -60, -30])
    {
        position.net_usd = Some(Decimal::from(value));
    }
    portfolio.history.clear();
    portfolio.sample();
    let source = portfolio.sources.values_mut().next().unwrap();
    source.positions[2].net_usd = Some(Decimal::from(80));
    portfolio.sample();
    let source = portfolio.sources.values().next().unwrap();
    let asset_key = crypto_portfolio_tui::model::asset_key(source, &source.positions[2]);
    let parent_key = "chart/others/positive";

    for (width, height) in [(70, 23), (100, 30), (160, 42)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut view = View {
            focus: Focus::Chart,
            legend_open: true,
            ..Default::default()
        };
        render(&mut terminal, &portfolio, &mut view);
        let parent = view
            .legend_row_keys
            .iter()
            .position(|key| key == parent_key)
            .unwrap();
        view.legend_table.select(Some(parent));
        render(&mut terminal, &portfolio, &mut view);
        assert_eq!(view.legend_group.as_ref().unwrap().key, parent_key);
        let chart_top = terminal
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .position(|row| {
                row.iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .contains("asset breakdown")
            })
            .unwrap() as u16;
        let chart_x = (1..width)
            .find(|x| terminal.backend().buffer()[(*x, chart_top)].symbol() == "┌")
            .unwrap();
        let chart_cells = |terminal: &Terminal<TestBackend>| -> Vec<_> {
            let buffer = terminal.backend().buffer();
            (chart_top..height - 10)
                .flat_map(|y| (chart_x..width).map(move |x| buffer[(x, y)].clone()))
                .collect()
        };
        let original_chart = chart_cells(&terminal);
        view.activate_legend_selection();
        let expanded = render(&mut terminal, &portfolio, &mut view);
        assert!(view.legend_open && view.expanded_others.contains(parent_key));
        assert!(expanded.iter().any(|line| line.contains("▾ Others")));
        assert!(
            expanded
                .iter()
                .any(|line| line.contains("Others total $140.00"))
        );
        assert_eq!(chart_cells(&terminal), original_chart);
        if width == 160 {
            assert!(
                expanded
                    .iter()
                    .any(|line| line.contains("% port.") && line.contains("% Others"))
            );
        }
        view.legend_table.select_next();
        let child = render(&mut terminal, &portfolio, &mut view);
        let selected = view.legend_table.selected().unwrap();
        assert_eq!(
            view.legend_row_keys[selected],
            format!("{parent_key}/{asset_key}")
        );
        assert!(
            child
                .iter()
                .any(|line| line.contains("portfolio 0.80% · Others 57.14%"))
        );
        assert!(
            child
                .iter()
                .any(|line| line.contains("Others total $140.00"))
        );
        assert_eq!(chart_cells(&terminal), original_chart);
        // Enter on a child collapses back onto the parent, even when the
        // same asset has a historical root elsewhere in the legend.
        view.activate_legend_selection();
        render(&mut terminal, &portfolio, &mut view);
        assert!(view.legend_open && !view.expanded_others.contains(parent_key));
        assert_eq!(
            view.legend_row_keys[view.legend_table.selected().unwrap()],
            parent_key
        );
        assert!(
            !view
                .legend_row_keys
                .iter()
                .any(|key| key.starts_with(&format!("{parent_key}/")))
        );
        assert_eq!(chart_cells(&terminal), original_chart);
    }
}

#[test]
fn snapshot_confirmation_and_errors_remain_visible_in_both_modes() {
    let portfolio = demo::portfolio();
    for historical in [false, true] {
        let mut view = View::default();
        view.historical.enabled = historical;
        view.show_snapshot_notice(
            "Saved partial snapshot: /tmp/archive/captured.json".into(),
            true,
        );
        let mut terminal = Terminal::new(TestBackend::new(140, 42)).unwrap();
        let lines = render(&mut terminal, &portfolio, &mut view);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("Saved partial snapshot"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("/tmp/archive/captured.json"))
        );
        view.show_snapshot_notice("Snapshot failed: disk is not writable".into(), true);
        let lines = render(&mut terminal, &portfolio, &mut view);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("Snapshot failed: disk is not writable"))
        );
    }
}
