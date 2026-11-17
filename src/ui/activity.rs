//! The activity column browses account references, independently of valuations.
use super::short;
use crate::activity::{
    ActivityData, ActivityUpdate, Transaction, TransactionStatus, WalletActivity, display_text,
};
use ratatui::{
    prelude::*,
    widgets::{Block, Cell, Paragraph, Row, Table, TableState, Wrap},
};
use std::collections::BTreeSet;

#[derive(Default)]
pub struct ActivityView {
    /// Whether the historical dashboard has an activity panel.
    pub available: bool,
    pub loaded: bool,
    pub limit: usize,
    pub data: ActivityData,
    pub chain: Option<String>,
    pub wallet: Option<String>,
    pub table: TableState,
    pub loading: bool,
    pub detail_loading: Option<(String, String)>,
    pub message: Option<String>,
    pub details_scroll: u16,
}
impl ActivityView {
    pub fn rows(&self) -> Vec<(&WalletActivity, &Transaction)> {
        let mut rows: Vec<_> = self
            .data
            .wallets
            .values()
            .filter(|wallet| {
                self.chain.as_ref().is_none_or(|c| c == &wallet.chain)
                    && self.wallet.as_ref().is_none_or(|w| w == &wallet.wallet)
            })
            .flat_map(|wallet| {
                wallet
                    .transactions
                    .iter()
                    .map(move |transaction| (wallet, transaction))
            })
            .collect();
        // Timestamps are comparable across chains; execution cursors are not.
        // Undated entries follow dated ones, ordered within each chain/wallet.
        rows.sort_by(|(a_wallet, a), (b_wallet, b)| {
            b.at.cmp(&a.at)
                .then_with(|| a_wallet.chain.cmp(&b_wallet.chain))
                .then_with(|| a_wallet.wallet.cmp(&b_wallet.wallet))
                .then_with(|| {
                    // Binplorer lists have second-level times and no block
                    // indexes. Preserve their supplied order within a second,
                    // including after a selected row gains full details.
                    if a_wallet.chain == "bsc" {
                        std::cmp::Ordering::Equal
                    } else {
                        b.slot
                            .cmp(&a.slot)
                            .then_with(|| b.block_offset.cmp(&a.block_offset))
                            .then_with(|| a.signature.cmp(&b.signature))
                    }
                })
        });
        rows
    }
    pub fn selected(&self) -> Option<(&WalletActivity, &Transaction)> {
        self.table
            .selected()
            .and_then(|i| self.rows().get(i).copied())
    }
    pub fn selected_identity(&self) -> Option<(String, String)> {
        self.selected()
            .map(|(wallet, transaction)| (wallet.key(), transaction.signature.clone()))
    }
    pub fn move_selection(&mut self, down: bool, amount: usize) {
        let len = self.rows().len();
        self.table.select(if len == 0 {
            None
        } else {
            let current = self.table.selected().unwrap_or(0).min(len - 1);
            Some(if down {
                current.saturating_add(amount).min(len - 1)
            } else {
                current.saturating_sub(amount)
            })
        });
        self.details_scroll = 0;
        self.message = None;
    }
    pub fn cycle_chain(&mut self) {
        let values: Vec<_> = self
            .data
            .wallets
            .values()
            .map(|w| w.chain.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.chain = next_filter(self.chain.as_deref(), &values);
        self.wallet = None;
        self.reset_selection();
    }
    pub fn cycle_wallet(&mut self) {
        let values: Vec<_> = self
            .data
            .wallets
            .values()
            .filter(|w| self.chain.as_ref().is_none_or(|c| c == &w.chain))
            .map(|w| w.wallet.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.wallet = next_filter(self.wallet.as_deref(), &values);
        self.reset_selection();
    }
    fn reset_selection(&mut self) {
        self.table = TableState::default();
        self.table.select((!self.rows().is_empty()).then_some(0));
        self.details_scroll = 0;
        self.message = None;
    }
    pub fn apply(&mut self, update: ActivityUpdate) {
        match update {
            ActivityUpdate::Refreshed(mut data) => {
                let selected = self.selected_identity();
                // A detail request can finish while the latest list is loading.
                for (key, wallet) in &mut data.wallets {
                    for transaction in &mut wallet.transactions {
                        let previous = self.data.wallets.get(key).and_then(|old| {
                            old.transactions
                                .iter()
                                .find(|t| t.signature == transaction.signature)
                        });
                        transaction.reuse_details_from(previous);
                    }
                }
                self.data = data;
                self.loading = false;
                self.restore_selection(selected);
            }
            ActivityUpdate::Details {
                wallet_key,
                signature,
                result,
            } => {
                let requested = (wallet_key.clone(), signature.clone());
                if self.detail_loading.as_ref() == Some(&requested) {
                    self.detail_loading = None;
                }
                match result {
                    Ok(transaction) => {
                        let selected = self.selected_identity();
                        if let Some(old) = self.data.wallets.get_mut(&wallet_key).and_then(|w| {
                            w.transactions.iter_mut().find(|t| t.signature == signature)
                        }) {
                            // Basic indexer metadata can be enriched by Enter.
                            // Other providers retain their list memo/summary.
                            if old
                                .details
                                .as_ref()
                                .is_some_and(|details| details.incomplete)
                            {
                                old.summary.clone_from(&transaction.summary);
                                old.slot = transaction.slot.or(old.slot);
                                old.block_offset = transaction.block_offset.or(old.block_offset);
                            }
                            old.at = transaction.at.or(old.at);
                            old.status = transaction.status;
                            old.details = transaction.details;
                        }
                        // Details can supply a previously missing timestamp,
                        // moving the row without changing the user's selection.
                        self.restore_selection(selected);
                    }
                    Err(error) if self.selected_identity() == Some(requested) => {
                        self.message = Some(format!("Details unavailable: {error:#}"))
                    }
                    Err(_) => {}
                }
            }
            ActivityUpdate::Failed(message) => {
                self.loading = false;
                self.detail_loading = None;
                self.message = Some(message);
            }
        }
    }
    fn restore_selection(&mut self, selected: Option<(String, String)>) {
        let rows = self.rows();
        let index = selected
            .and_then(|id| {
                rows.iter()
                    .position(|(w, t)| (w.key(), t.signature.clone()) == id)
            })
            .or_else(|| (!rows.is_empty()).then_some(0));
        self.table.select(index);
    }
}
fn next_filter(current: Option<&str>, values: &[String]) -> Option<String> {
    match current {
        None => values.first().cloned(),
        Some(current) => values
            .iter()
            .position(|v| v == current)
            .and_then(|i| values.get(i + 1))
            .cloned(),
    }
}
/// Render inside the history page; history owns the header, footer and focus.
pub(super) fn draw_panel(frame: &mut Frame, view: &mut ActivityView, area: Rect, focused: bool) {
    let count = view.rows().len();
    let block = Block::bordered()
        .title(format!(" recent activity · {count} shown "))
        .border_style(Style::default().fg(if focused {
            Color::Cyan
        } else {
            Color::DarkGray
        }));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let small_panel = area.height < 18;
    let details_height = if area.height >= 25 {
        10
    } else if small_panel {
        3
    } else {
        5
    };
    let sections = Layout::vertical([
        Constraint::Length(if small_panel { 1 } else { 2 }),
        Constraint::Fill(1),
        Constraint::Length(details_height),
        Constraint::Length(if small_panel { 1 } else { 2 }),
    ])
    .split(inner);
    let filters = format!(
        "chain: {} · wallet: {}\nLatest {} per wallet · {}",
        view.chain.as_deref().unwrap_or("all"),
        view.wallet
            .as_deref()
            .map(short)
            .unwrap_or_else(|| "all".into()),
        view.limit,
        if view.loading {
            "loading…"
        } else {
            "r: refresh"
        },
    );
    frame.render_widget(Paragraph::new(filters), sections[0]);
    let compact = inner.width < 90;
    let rows = view.rows();
    let table_rows = rows
        .iter()
        .map(|(wallet, transaction)| {
            let time = transaction
                .at
                .map(|t| t.strftime("%m-%d %H:%M:%S").to_string())
                .unwrap_or_else(|| {
                    transaction
                        .slot
                        .map(|cursor| match wallet.chain.as_str() {
                            "solana" | "thru" => format!("slot {cursor}"),
                            _ => format!("block {cursor}"),
                        })
                        .unwrap_or_else(|| "API event".into())
                });
            let color = match transaction.status {
                TransactionStatus::Success => Color::LightGreen,
                TransactionStatus::Failed => Color::Red,
                TransactionStatus::Unknown => Color::Yellow,
            };
            let wallet_name = if compact {
                format!(
                    "{}/{}",
                    match wallet.chain.as_str() {
                        "hyperliquid" => "core",
                        "solana" => "sol",
                        chain => chain,
                    },
                    wallet
                        .wallet
                        .chars()
                        .take(if wallet.wallet.starts_with("0x") {
                            6
                        } else {
                            4
                        })
                        .collect::<String>()
                )
            } else {
                format!("{}/{}", wallet.chain, short(&wallet.wallet))
            };
            let mut cells = vec![
                Cell::from(wallet_name),
                Cell::from(time),
                Cell::from(transaction.status.label()).style(Style::default().fg(color)),
            ];
            if !compact {
                cells.push(Cell::from(display_text(&transaction.summary, 160)));
            }
            cells.push(Cell::from(if compact {
                display_text(&transaction.summary, 160)
            } else {
                short(&transaction.signature)
            }));
            Row::new(cells)
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        let empty = if view.data.wallets.is_empty() {
            "No activity wallets configured."
        } else if view.loading {
            "Loading recent account transactions…"
        } else {
            "No transactions returned. Check refresh errors below."
        };
        frame.render_widget(
            Paragraph::new(empty).wrap(Wrap { trim: false }),
            sections[1],
        );
    } else {
        let widths = if compact {
            vec![
                Constraint::Length(13),
                Constraint::Length(15),
                Constraint::Length(7),
                Constraint::Fill(1),
            ]
        } else {
            vec![
                Constraint::Length(23),
                Constraint::Length(18),
                Constraint::Length(8),
                Constraint::Fill(1),
                Constraint::Length(13),
            ]
        };
        let headers = if compact {
            vec!["wallet", "UTC / slot", "status", "activity"]
        } else {
            vec![
                "chain/wallet",
                "time · UTC / slot",
                "status",
                "activity / memo",
                "transaction",
            ]
        };
        let table = Table::new(table_rows, widths)
            .header(Row::new(headers).bold())
            .highlight_symbol(if focused { "› " } else { "  " })
            .row_highlight_style(Style::default().bg(Color::DarkGray));
        frame.render_stateful_widget(table, sections[1], &mut view.table);
    }
    frame.render_widget(
        Paragraph::new(detail_text(view))
            .wrap(Wrap { trim: false })
            .scroll((view.details_scroll, 0))
            .block(
                Block::default()
                    .borders(ratatui::widgets::Borders::TOP)
                    .title(" transaction details · Enter "),
            ),
        sections[2],
    );
    let errors: Vec<_> = view
        .data
        .wallets
        .values()
        .filter_map(|wallet| {
            wallet
                .error
                .as_ref()
                .map(|e| format!("{}/{}: {e}", wallet.chain, short(&wallet.wallet)))
        })
        .collect();
    let warning = !errors.is_empty() || view.message.is_some() || view.data.cache_error.is_some();
    let status = view
        .message
        .clone()
        .or_else(|| view.data.cache_error.clone())
        .unwrap_or_else(|| {
            if !errors.is_empty() {
                format!(
                    "{} refresh error(s) · cached entries retained · {}",
                    errors.len(),
                    errors.join(" | ")
                )
            } else {
                "Recent activity · newest first".into()
            }
        });
    frame.render_widget(
        Paragraph::new(status)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(if warning {
                Color::Yellow
            } else {
                Color::DarkGray
            })),
        sections[3],
    );
}

fn detail_text(view: &ActivityView) -> String {
    let Some((wallet, transaction)) = view.selected() else {
        return "Select a transaction with ↑/↓. Press Enter to fetch its details.".into();
    };
    let fetched = wallet
        .fetched_at
        .map(|at| at.to_string())
        .unwrap_or_else(|| "not loaded".into());
    let state = match transaction.slot {
        Some(block) if wallet.chain == "hyperliquid" => format!("Core block {block}"),
        Some(slot) if matches!(wallet.chain.as_str(), "solana" | "thru") => format!("slot {slot}"),
        Some(block) => format!("block {block}"),
        None if wallet.chain == "bsc" => "indexed transaction · block unavailable".into(),
        None => "API ledger event · block unavailable".into(),
    };
    let mut lines = vec![format!(
        "{} · {} · {state}",
        wallet.chain,
        display_text(&wallet.label, 80)
    )];
    lines.push(format!(
        "Activity: {}",
        display_text(&transaction.summary, 160)
    ));
    if let Some(details) = &transaction.details {
        lines.push(format!(
            "{} · fee {} · wallet signed: {}",
            transaction.status.label(),
            details.fee.as_deref().unwrap_or("unknown"),
            details
                .wallet_signed
                .map(|s| if s { "yes" } else { "no" })
                .unwrap_or("unknown")
        ));
        if !details.programs.is_empty() {
            lines.push(format!("Programs: {}", details.programs.join(", ")));
        }
        lines.extend(details.balance_changes.iter().cloned());
        if let Some(error) = &details.error {
            lines.push(format!("Execution error: {error}"));
        }
        if details.incomplete {
            lines.push(if view.detail_loading == view.selected_identity() {
                "Loading full transaction details…".into()
            } else {
                "Press Enter to load full transaction details.".into()
            });
        }
    } else if view.detail_loading == view.selected_identity() {
        lines.push("Loading transaction details…".into());
    } else {
        lines.push("Press Enter to load programs, fees and balance changes.".into());
    }
    let identifier = if transaction.signature.starts_with("core-event:") {
        "Event ID"
    } else {
        "Transaction"
    };
    lines.push(format!("{identifier} {}", transaction.signature));
    lines.push(format!("Wallet {}", wallet.wallet));
    lines.push(format!("List fetched {fetched}"));
    if let Some(details) = &transaction.details {
        lines.extend(details.notes.iter().cloned());
    }
    if let Some(error) = &wallet.error {
        lines.push(format!(
            "Latest list refresh failed; cached entries shown: {error}"
        ));
    }
    lines.join("\n")
}
