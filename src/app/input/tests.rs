use super::*;
use crate::ui::historical::HistoricalFocus;

fn press(view: &mut View, code: KeyCode) -> Action {
    handle_key(
        view,
        &Portfolio::default(),
        &TokenFilter::default(),
        KeyEvent::new(code, KeyModifiers::NONE),
    )
}

#[test]
fn refresh_targets_the_active_context_and_navigation_has_no_refresh_effect() {
    let mut view = View::default();
    assert_eq!(
        press(&mut view, KeyCode::Char('r')),
        Action::RefreshPortfolio
    );
    view.status_open = true;
    assert_eq!(
        press(&mut view, KeyCode::Char('r')),
        Action::RefreshPortfolio
    );
    view.status_open = false;
    view.historical.enabled = true;
    assert_eq!(press(&mut view, KeyCode::Char('r')), Action::ReloadHistory);
    view.historical.focus = HistoricalFocus::Activity;
    assert_eq!(
        press(&mut view, KeyCode::Char('r')),
        Action::RefreshActivity
    );
    for key in [
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Down,
        KeyCode::Up,
        KeyCode::Right,
        KeyCode::Left,
    ] {
        assert_eq!(press(&mut view, key), Action::Continue);
    }
}

#[test]
fn escape_closes_overlays_or_leaves_activity_before_quitting() {
    let mut view = View {
        status_open: true,
        ..Default::default()
    };
    assert_eq!(press(&mut view, KeyCode::Esc), Action::Continue);
    assert!(!view.status_open);
    view.legend_open = true;
    assert_eq!(press(&mut view, KeyCode::Esc), Action::Continue);
    assert!(!view.legend_open);
    assert_eq!(press(&mut view, KeyCode::Esc), Action::Quit);
    view.historical.enabled = true;
    view.historical.focus = HistoricalFocus::Activity;
    assert_eq!(press(&mut view, KeyCode::Esc), Action::Continue);
    assert!(view.historical.focus == HistoricalFocus::Snapshots);
    assert_eq!(press(&mut view, KeyCode::Esc), Action::Quit);
}

#[test]
fn q_closes_the_active_overlay_before_quitting_the_application() {
    let mut view = View {
        status_open: true,
        ..Default::default()
    };
    assert_eq!(press(&mut view, KeyCode::Char('q')), Action::Continue);
    assert!(!view.status_open);
    view.legend_open = true;
    assert_eq!(press(&mut view, KeyCode::Char('q')), Action::Continue);
    assert!(!view.legend_open);
    assert_eq!(press(&mut view, KeyCode::Char('q')), Action::Quit);
}

#[test]
fn enter_is_context_specific_and_chart_navigation_retains_legend_behavior() {
    let mut view = View::default();
    assert_eq!(press(&mut view, KeyCode::Enter), Action::Continue);
    assert!(!view.legend_open);
    assert!(!view.details_focused());
    view.focus = Focus::Chart;
    assert_eq!(press(&mut view, KeyCode::Enter), Action::Continue);
    assert!(view.legend_open);
    view.legend_table.select(Some(2));
    assert_eq!(press(&mut view, KeyCode::Enter), Action::Continue);
    assert!(view.legend_open);
    assert_eq!(view.legend_table.selected(), Some(2));
    assert_eq!(press(&mut view, KeyCode::Tab), Action::Continue);
    assert!(!view.legend_open);
    assert_eq!(view.focus, Focus::Protocol);
    view.historical.enabled = true;
    view.historical.focus = HistoricalFocus::Activity;
    assert_eq!(
        press(&mut view, KeyCode::Enter),
        Action::LoadActivityDetails
    );
}

#[test]
fn position_details_scroll_without_moving_the_selected_row_and_return_to_it() {
    let state = crate::demo::portfolio();
    let filter = TokenFilter::default();
    let press = |view: &mut View, code| {
        handle_key(
            view,
            &state,
            &filter,
            KeyEvent::new(code, KeyModifiers::NONE),
        )
    };
    for origin in [Focus::Wallet, Focus::Protocol] {
        for back in [KeyCode::Enter, KeyCode::Esc, KeyCode::Tab, KeyCode::BackTab] {
            let mut view = View {
                focus: origin,
                ..Default::default()
            };
            assert_eq!(press(&mut view, KeyCode::Down), Action::Continue);
            let wallet = view.wallet_table.selected();
            let protocol = view.protocol_table.selected();
            assert_eq!(press(&mut view, KeyCode::Enter), Action::Continue);
            assert!(view.details_focused());
            assert_eq!(view.details_scroll, ui::DETAILS_PAGE_ROWS);
            assert_eq!(press(&mut view, KeyCode::Down), Action::Continue);
            assert_eq!(view.details_scroll, ui::DETAILS_PAGE_ROWS + 1);
            assert_eq!(press(&mut view, KeyCode::Up), Action::Continue);
            assert_eq!(press(&mut view, KeyCode::PageUp), Action::Continue);
            assert!(view.details_focused());
            assert_eq!(view.details_scroll, ui::DETAILS_PAGE_ROWS);
            assert_eq!(press(&mut view, back), Action::Continue);
            assert!(!view.details_focused());
            assert_eq!(view.focus, origin);
            assert_eq!(view.wallet_table.selected(), wallet);
            assert_eq!(view.protocol_table.selected(), protocol);
            assert_eq!(view.details_scroll, 0);

            assert_eq!(press(&mut view, KeyCode::Tab), Action::Continue);
            assert_eq!(
                view.focus,
                if origin == Focus::Wallet {
                    Focus::Chart
                } else {
                    Focus::Wallet
                }
            );
        }
    }
}

#[test]
fn focused_details_follow_the_position_after_a_refresh_and_stop_at_the_last_line() {
    use ratatui::{Terminal, backend::TestBackend, style::Color};

    let mut state = crate::demo::portfolio();
    let mut view = View::default();
    let filter = TokenFilter::default();
    for code in [KeyCode::Down, KeyCode::Enter] {
        assert_eq!(
            handle_key(
                &mut view,
                &state,
                &filter,
                KeyEvent::new(code, KeyModifiers::NONE)
            ),
            Action::Continue
        );
    }
    assert!(view.details_focused());
    let wallet = state
        .sources
        .get_mut("solana/DemoMainWallet/Wallet")
        .unwrap();
    wallet.positions[0].details = (0..20)
        .map(|i| format!("SOL accounting note {i}\n"))
        .collect();
    wallet.positions[1].net_usd = Some(100_000.into());
    let mut terminal = Terminal::new(TestBackend::new(70, 23)).unwrap();
    let mut render = |view: &mut View| {
        terminal
            .draw(|frame| ui::draw(frame, &state, view, &filter, &Default::default(), true))
            .unwrap();
        let rows = terminal.backend().buffer().content.chunks(70);
        let (title_index, title_cell) = rows
            .clone()
            .enumerate()
            .find_map(|(index, row)| {
                let text: String = row.iter().map(|cell| cell.symbol()).collect();
                text.contains("accounting and source")
                    .then_some((index, &row[0]))
            })
            .unwrap();
        assert_eq!(title_cell.fg, Color::Cyan);
        rows.skip(title_index)
            .take(8)
            .flatten()
            .map(|cell| cell.symbol())
            .collect::<String>()
    };
    let first = render(&mut view);
    assert_eq!(view.wallet_table.selected(), Some(1));
    assert!(first.contains("SOL · Wallet"));
    assert!(first.contains("$12,575.00"));
    assert!(first.contains("Balance   125.75 SOL"));
    assert!(first.contains("Quote     $100 · DEMO"));
    assert!(first.contains("state slot 300000020"));
    assert!(first.contains("Enter/Esc/Tab: back"));
    assert!(!first.contains("SOL accounting note 0"));

    view.scroll_details(true, ui::DETAILS_PAGE_ROWS);
    assert!(render(&mut view).contains("SOL accounting note 0"));
    view.details_scroll = u16::MAX;
    let last = render(&mut view);
    assert!(last.contains("SOL · Wallet"));
    assert!(last.contains("$12,575.00"));
    assert!(last.contains("Account DemoMainWallet"));
    let clamped = view.details_scroll;
    view.scroll_details(true, 1);
    assert_eq!(last, render(&mut view));
    assert_eq!(view.details_scroll, clamped);
    view.scroll_details(false, 1);
    assert_ne!(last, render(&mut view));
}

#[test]
fn global_keys_keep_priority_and_offline_history_cannot_toggle_live() {
    let mut view = View::default();
    for mode in 0..4 {
        view.historical.enabled = mode >= 2;
        view.status_open = mode == 1;
        view.historical.focus = HistoricalFocus::Activity;
        assert_eq!(
            press(&mut view, KeyCode::Char('s')),
            Action::RequestSnapshot
        );
        assert_eq!(press(&mut view, KeyCode::Char('t')), Action::ToggleHistory);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(
            handle_key(
                &mut view,
                &Portfolio::default(),
                &TokenFilter::default(),
                ctrl_c
            ),
            Action::Quit
        );
    }
    view.historical.offline = true;
    assert_eq!(press(&mut view, KeyCode::Char('t')), Action::Continue);
    let mut released = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
    released.kind = KeyEventKind::Release;
    assert_eq!(
        handle_key(
            &mut view,
            &Portfolio::default(),
            &TokenFilter::default(),
            released
        ),
        Action::Continue
    );
}

#[test]
fn live_chain_and_wallet_navigation_updates_collection_scope_before_data_arrives() {
    let mut state = Portfolio::default();
    state.chains.insert("solana".into(), Default::default());
    state.collection.wallets.insert(
        "solana".into(),
        vec!["wallet-one".into(), "wallet-two".into()],
    );
    let mut view = View::default();
    for (key, expected_wallet) in [
        ('c', None),
        ('w', Some("wallet-one")),
        ('w', Some("wallet-two")),
        ('w', None),
    ] {
        assert_eq!(
            handle_key(
                &mut view,
                &state,
                &TokenFilter::default(),
                KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE)
            ),
            Action::SelectScope
        );
        assert_eq!(view.chain.as_deref(), Some("solana"));
        assert_eq!(view.wallet.as_deref(), expected_wallet);
    }
    view.historical.enabled = true;
    view.historical.focus = HistoricalFocus::Activity;
    assert_eq!(press(&mut view, KeyCode::Char('c')), Action::Continue);
    assert_eq!(press(&mut view, KeyCode::Char('w')), Action::Continue);
}
