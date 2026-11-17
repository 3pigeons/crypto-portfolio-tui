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
    view.focus = Focus::Chart;
    assert_eq!(press(&mut view, KeyCode::Enter), Action::Continue);
    assert!(view.legend_open);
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
