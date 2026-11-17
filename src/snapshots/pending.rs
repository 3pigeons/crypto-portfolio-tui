//! One user-triggered request follows the live chart until its outstanding
//! updates publish. A fast chain starting another refresh cannot starve it.
use super::SavedSnapshot;
use crate::model::Portfolio;
use anyhow::{Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

pub struct PendingSnapshot {
    refreshes: BTreeMap<String, u64>,
    required_refresh: Option<u64>,
}
impl PendingSnapshot {
    pub fn request(portfolio: &Portfolio) -> Self {
        let refreshes = portfolio
            .chains
            .iter()
            .filter(|(_, state)| state.refreshing)
            .map(|(chain, _)| {
                (
                    chain.clone(),
                    portfolio
                        .refresh_generations
                        .get(chain)
                        .copied()
                        .unwrap_or(0),
                )
            })
            .collect();
        Self {
            refreshes,
            required_refresh: None,
        }
    }

    pub fn after_full_refresh(portfolio: &Portfolio, id: u64) -> Self {
        let mut request = Self::request(portfolio);
        // An older in-flight publication cannot satisfy a newly requested
        // capture; completion belongs to the full-wallet refresh ticket.
        request.refreshes.clear();
        request.required_refresh = Some(id);
        request
    }
    pub fn refresh_id(&self) -> Option<u64> {
        self.required_refresh
    }

    pub fn waiting_for(&self, portfolio: &Portfolio) -> Vec<String> {
        let loaded: BTreeSet<_> = portfolio
            .sources
            .values()
            .map(|s| s.chain.as_str())
            .collect();
        let mut waiting = BTreeSet::new();
        for chain in portfolio.chains.keys() {
            let refreshed = self.required_refresh.is_none_or(|id| {
                portfolio
                    .collection
                    .snapshot
                    .as_ref()
                    .is_some_and(|request| request.id == id && request.completed.contains(chain))
            });
            if !refreshed || !loaded.contains(chain.as_str()) {
                waiting.insert(chain.clone());
            }
        }
        for (chain, generation) in &self.refreshes {
            if portfolio.chains.contains_key(chain)
                && portfolio
                    .refresh_generations
                    .get(chain)
                    .copied()
                    .unwrap_or(0)
                    <= *generation
            {
                waiting.insert(chain.clone());
            }
        }
        for key in portfolio.errors.keys() {
            let chain = key.split('/').next().unwrap_or(key);
            if portfolio.chains.contains_key(chain) {
                waiting.insert(chain.into());
            }
        }
        waiting.into_iter().collect()
    }

    pub fn message(&self, portfolio: &Portfolio) -> String {
        let waiting = self.waiting_for(portfolio);
        if waiting.is_empty() {
            "Snapshot queued · waiting for the portfolio bar · s: cancel".into()
        } else {
            format!(
                "Snapshot queued · waiting for {} · s: cancel",
                waiting.join(", ")
            )
        }
    }

    pub fn capture_if_ready(&self, portfolio: &Portfolio) -> Result<Option<SavedSnapshot>> {
        if !self.waiting_for(portfolio).is_empty() || !portfolio.errors.is_empty() {
            return Ok(None);
        }
        let Some(bar) = portfolio.history.back() else {
            return Ok(None);
        };
        // A successful chain publication and its bar are committed together.
        // Head polls or new refresh starts do not change these saved values.
        ensure!(
            bar.total_usd == portfolio.total(),
            "Live portfolio does not match its latest bar; waiting for another refresh"
        );
        let snapshot = SavedSnapshot::capture(portfolio, None, bar.at)?;
        ensure!(
            snapshot.point.partial == bar.partial,
            "Live coverage does not match its latest bar; waiting for another refresh"
        );
        Ok(Some(snapshot))
    }
}
