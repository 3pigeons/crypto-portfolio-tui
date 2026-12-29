//! Context-specific navigation. Local view changes happen here; I/O returns
//! an explicit Action for the application to execute.
use crate::{
    config::TokenFilter,
    model::Portfolio,
    ui::{self, Focus, View},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    Continue,
    Quit,
    RequestSnapshot,
    ToggleHistory,
    ReloadHistory,
    RefreshPortfolio,
    SelectScope,
    RefreshActivity,
    LoadActivityDetails,
}
pub(super) fn handle_key(
    view: &mut View,
    state: &Portfolio,
    filter: &TokenFilter,
    key: KeyEvent,
) -> Action {
    if key.kind != KeyEventKind::Press {
        return Action::Continue;
    }
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Action::Quit;
    }
    if key.code == KeyCode::Char('s') {
        return Action::RequestSnapshot;
    }
    if key.code == KeyCode::Char('t') && !view.historical.offline {
        return Action::ToggleHistory;
    }
    if view.historical.enabled {
        return if view.historical.focus == ui::historical::HistoricalFocus::Activity {
            activity_key(view, key.code)
        } else {
            history_key(view, key.code)
        };
    }
    if key.code == KeyCode::Char('i') {
        view.toggle_status(state);
        return Action::Continue;
    }
    if view.status_open {
        return status_key(view, key.code, state);
    }
    if view.legend_open {
        return legend_key(view, key.code);
    }
    live_key(view, key.code, state, filter)
}

fn activity_key(view: &mut View, key: KeyCode) -> Action {
    match key {
        KeyCode::Char('q') => return Action::Quit,
        KeyCode::Esc => view.historical.focus = ui::historical::HistoricalFocus::Snapshots,
        KeyCode::Tab => view.historical.cycle_panel(false, view.activity.available),
        KeyCode::BackTab => view.historical.cycle_panel(true, view.activity.available),
        KeyCode::Right => view.historical.move_selection(true, 1),
        KeyCode::Left => view.historical.move_selection(false, 1),
        KeyCode::Char('c') => view.activity.cycle_chain(),
        KeyCode::Char('w') => view.activity.cycle_wallet(),
        KeyCode::Down | KeyCode::Char('j') => view.activity.move_selection(true, 1),
        KeyCode::Up | KeyCode::Char('k') => view.activity.move_selection(false, 1),
        KeyCode::Home => view.activity.move_selection(false, usize::MAX),
        KeyCode::End => view.activity.move_selection(true, usize::MAX),
        KeyCode::PageDown => {
            view.activity.details_scroll = view.activity.details_scroll.saturating_add(4)
        }
        KeyCode::PageUp => {
            view.activity.details_scroll = view.activity.details_scroll.saturating_sub(4)
        }
        KeyCode::Char('r') => return Action::RefreshActivity,
        KeyCode::Enter => return Action::LoadActivityDetails,
        _ => {}
    }
    Action::Continue
}

fn history_key(view: &mut View, key: KeyCode) -> Action {
    match key {
        KeyCode::Char('q') | KeyCode::Esc => return Action::Quit,
        KeyCode::Char('r') => return Action::ReloadHistory,
        KeyCode::Tab => view.historical.cycle_panel(false, view.activity.available),
        KeyCode::BackTab => view.historical.cycle_panel(true, view.activity.available),
        KeyCode::Char('g') => view.historical.allocation.cycle_grouping(),
        KeyCode::Enter if view.historical.focus == ui::historical::HistoricalFocus::Allocation => {
            view.historical.allocation.toggle_others()
        }
        KeyCode::Right => view.historical.move_selection(true, 1),
        KeyCode::Left => view.historical.move_selection(false, 1),
        KeyCode::Down | KeyCode::Char('j') => view.historical.move_focused(true, 1),
        KeyCode::Up | KeyCode::Char('k') => view.historical.move_focused(false, 1),
        KeyCode::PageDown => view.historical.move_focused(true, 10),
        KeyCode::PageUp => view.historical.move_focused(false, 10),
        KeyCode::Home => view.historical.select_focused_end(false),
        KeyCode::End => view.historical.select_focused_end(true),
        _ => {}
    }
    Action::Continue
}

fn status_key(view: &mut View, key: KeyCode, state: &Portfolio) -> Action {
    match key {
        KeyCode::Char('q') | KeyCode::Esc => view.status_open = false,
        KeyCode::Down | KeyCode::Char('j') => view.move_status_selection(state, true),
        KeyCode::Up | KeyCode::Char('k') => view.move_status_selection(state, false),
        KeyCode::PageDown => {
            view.status_details_scroll = view.status_details_scroll.saturating_add(4)
        }
        KeyCode::PageUp => {
            view.status_details_scroll = view.status_details_scroll.saturating_sub(4)
        }
        KeyCode::Char('r') => return Action::RefreshPortfolio,
        _ => {}
    }
    Action::Continue
}

fn legend_key(view: &mut View, key: KeyCode) -> Action {
    match key {
        KeyCode::Char('q') | KeyCode::Esc => view.legend_open = false,
        KeyCode::Enter => view.activate_legend_selection(),
        KeyCode::Down | KeyCode::Char('j') => view.legend_table.select_next(),
        KeyCode::Up | KeyCode::Char('k') => view.legend_table.select_previous(),
        KeyCode::PageDown => view.legend_table.scroll_down_by(10),
        KeyCode::PageUp => view.legend_table.scroll_up_by(10),
        KeyCode::Tab => {
            view.legend_open = false;
            view.cycle_focus(false);
        }
        KeyCode::BackTab => {
            view.legend_open = false;
            view.cycle_focus(true);
        }
        _ => {}
    }
    Action::Continue
}

fn live_key(view: &mut View, key: KeyCode, state: &Portfolio, filter: &TokenFilter) -> Action {
    match key {
        KeyCode::Enter | KeyCode::Esc if view.details_focused() => view.leave_details(),
        KeyCode::Char('q') | KeyCode::Esc => return Action::Quit,
        KeyCode::Char('c') => {
            view.cycle_chain(state);
            return Action::SelectScope;
        }
        KeyCode::Char('w') => {
            view.cycle_wallet(state);
            return Action::SelectScope;
        }
        KeyCode::Char('h') => {
            view.show_hidden = !view.show_hidden;
            view.reset();
        }
        KeyCode::Enter if view.focus == Focus::Chart => view.legend_open = true,
        KeyCode::Enter => view.focus_details(state, filter),
        KeyCode::Tab => view.cycle_focus(false),
        KeyCode::BackTab => view.cycle_focus(true),
        KeyCode::PageDown if view.focus == Focus::Chart => {
            view.legend_open = true;
            view.legend_table.scroll_down_by(10);
        }
        KeyCode::PageUp if view.focus == Focus::Chart => {
            view.legend_open = true;
            view.legend_table.scroll_up_by(10);
        }
        KeyCode::PageDown => view.scroll_details(true, ui::DETAILS_PAGE_ROWS),
        KeyCode::PageUp => view.scroll_details(false, ui::DETAILS_PAGE_ROWS),
        KeyCode::Down | KeyCode::Char('j') if view.details_focused() => {
            view.scroll_details(true, 1)
        }
        KeyCode::Up | KeyCode::Char('k') if view.details_focused() => view.scroll_details(false, 1),
        KeyCode::Down | KeyCode::Char('j') => view.move_selection(true, state, filter),
        KeyCode::Up | KeyCode::Char('k') => view.move_selection(false, state, filter),
        KeyCode::Char('r') => return Action::RefreshPortfolio,
        _ => {}
    }
    Action::Continue
}

#[cfg(test)]
mod tests;
