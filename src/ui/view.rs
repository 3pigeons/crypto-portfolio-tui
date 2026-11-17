//! Panel focus, filters, selections and legend expansion state.
use super::rows;
use crate::{
    config::TokenFilter,
    model::{Portfolio, SourceSnapshot},
};
use ratatui::widgets::TableState;
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Focus {
    #[default]
    Wallet,
    Chart,
    Protocol,
}

pub struct LegendGroupSelection {
    pub key: String,
    pub parent_row: usize,
}

pub struct SnapshotNotice {
    pub message: String,
    pub warning: bool,
    expires_at: Instant,
}

#[derive(Default)]
pub struct View {
    pub thru_easter_egg: super::ThruEasterEgg,
    pub status_open: bool,
    pub status_table: TableState,
    pub status_details_scroll: u16,
    pub snapshot_notice: Option<SnapshotNotice>,
    pub historical: super::historical::HistoricalView,
    pub activity: super::activity::ActivityView,
    pub chain: Option<String>,
    pub wallet: Option<String>,
    pub show_hidden: bool,
    pub focus: Focus,
    pub wallet_table: TableState,
    pub protocol_table: TableState,
    pub details_scroll: u16,
    pub legend_open: bool,
    pub legend_table: TableState,
    pub expanded_others: BTreeSet<String>,
    pub legend_group: Option<LegendGroupSelection>,
    pub legend_row_keys: Vec<String>,
}

impl View {
    pub fn toggle_status(&mut self, portfolio: &Portfolio) {
        self.status_open = !self.status_open;
        if self.status_open {
            self.legend_open = false;
            let selected = self
                .issue_chain(portfolio)
                .or_else(|| {
                    self.chain
                        .as_ref()
                        .and_then(|chain| portfolio.chains.keys().position(|key| key == chain))
                })
                .or(self.status_table.selected())
                .filter(|i| *i < portfolio.chains.len())
                .or_else(|| (!portfolio.chains.is_empty()).then_some(0));
            self.status_table.select(selected);
            self.status_details_scroll = 0;
        }
    }
    fn issue_chain(&self, portfolio: &Portfolio) -> Option<usize> {
        super::issues::Issues::collect(portfolio).preferred_chain(portfolio, self.chain.as_deref())
    }
    pub fn move_status_selection(&mut self, portfolio: &Portfolio, down: bool) {
        let count = portfolio.chains.len();
        if count == 0 {
            self.status_table.select(None);
            return;
        }
        let selected = self.status_table.selected().unwrap_or(0).min(count - 1);
        self.status_table.select(Some(if down {
            (selected + 1).min(count - 1)
        } else {
            selected.saturating_sub(1)
        }));
        self.status_details_scroll = 0;
    }

    pub fn show_snapshot_notice(&mut self, message: String, warning: bool) {
        self.snapshot_notice = Some(SnapshotNotice {
            message,
            warning,
            expires_at: Instant::now() + Duration::from_secs(12),
        });
    }
    pub fn visible_snapshot_notice(&self) -> Option<&SnapshotNotice> {
        self.snapshot_notice
            .as_ref()
            .filter(|n| Instant::now() < n.expires_at)
    }

    pub fn activate_legend_selection(&mut self) {
        if let Some(group) = &self.legend_group {
            if !self.expanded_others.remove(&group.key) {
                self.expanded_others.insert(group.key.clone());
            }
            self.legend_table.select(Some(group.parent_row));
        } else {
            self.legend_open = false;
        }
    }

    pub fn cycle_focus(&mut self, backwards: bool) {
        self.focus = match (self.focus, backwards) {
            (Focus::Wallet, false) | (Focus::Protocol, true) => Focus::Chart,
            (Focus::Chart, false) | (Focus::Wallet, true) => Focus::Protocol,
            (Focus::Protocol, false) | (Focus::Chart, true) => Focus::Wallet,
        };
        self.details_scroll = 0;
    }

    pub fn matches(&self, source: &SourceSnapshot) -> bool {
        self.chain
            .as_ref()
            .is_none_or(|chain| chain == &source.chain)
            && self
                .wallet
                .as_ref()
                .is_none_or(|wallet| wallet == &source.wallet)
    }

    pub fn cycle_chain(&mut self, portfolio: &Portfolio) {
        let choices: Vec<_> = std::iter::once(None)
            .chain(portfolio.chains.keys().cloned().map(Some))
            .collect();
        let i = choices.iter().position(|c| c == &self.chain).unwrap_or(0);
        self.chain = choices[(i + 1) % choices.len()].clone();
        self.thru_easter_egg.select_chain(self.chain.as_deref());
        self.wallet = None;
        self.reset();
    }

    pub fn cycle_wallet(&mut self, portfolio: &Portfolio) {
        let mut wallets: Vec<_> = portfolio
            .sources
            .values()
            .filter(|s| self.chain.as_ref().is_none_or(|c| c == &s.chain))
            .map(|s| s.wallet.clone())
            .collect();
        wallets.extend(
            portfolio
                .collection
                .wallets
                .iter()
                .filter(|(chain, _)| {
                    self.chain
                        .as_ref()
                        .is_none_or(|selected| selected == *chain)
                })
                .flat_map(|(_, wallets)| wallets.iter().cloned()),
        );
        wallets.sort();
        wallets.dedup();
        let choices: Vec<_> = std::iter::once(None)
            .chain(wallets.into_iter().map(Some))
            .collect();
        let i = choices.iter().position(|w| w == &self.wallet).unwrap_or(0);
        self.wallet = choices[(i + 1) % choices.len()].clone();
        self.reset();
    }

    pub fn reset(&mut self) {
        self.wallet_table.select(None);
        self.protocol_table.select(None);
        self.details_scroll = 0;
    }

    pub fn move_selection(&mut self, down: bool, portfolio: &Portfolio, filter: &TokenFilter) {
        if self.focus == Focus::Chart {
            self.legend_open = true;
            if down {
                self.legend_table.select_next();
            } else {
                self.legend_table.select_previous();
            }
            return;
        }
        self.details_scroll = 0;
        let source = if self.focus == Focus::Wallet {
            "Wallet"
        } else {
            "Protocol"
        };
        let count = rows(portfolio, self, filter, source).len();
        let table = if self.focus == Focus::Wallet {
            &mut self.wallet_table
        } else {
            &mut self.protocol_table
        };
        if count == 0 {
            table.select(None);
            return;
        }
        let next = match table.selected() {
            None => 0,
            Some(i) if down => (i + 1) % count,
            Some(i) => (i + count - 1) % count,
        };
        table.select(Some(next));
    }
}
