//! Collection intent and configured wallet choices, independent of UI state.
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct CollectionScope {
    pub chain: Option<String>,
    pub wallet: Option<String>,
}
impl CollectionScope {
    pub fn matches(&self, chain: &str, wallet: &str) -> bool {
        self.chain
            .as_deref()
            .is_none_or(|selected| selected == chain)
            && self
                .wallet
                .as_deref()
                .is_none_or(|selected| selected == wallet)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SnapshotRefresh {
    pub id: u64,
    pub completed: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CollectionStatus {
    pub scope: CollectionScope,
    pub wallets: BTreeMap<String, Vec<String>>,
    pub snapshot: Option<SnapshotRefresh>,
}
impl CollectionStatus {
    pub fn effective_scope(&self) -> CollectionScope {
        if self.snapshot.is_some() {
            CollectionScope::default()
        } else {
            self.scope.clone()
        }
    }

    pub fn chain_active(&self, chain: &str) -> bool {
        let scope = self.effective_scope();
        scope
            .chain
            .as_deref()
            .is_none_or(|selected| selected == chain)
            && scope.wallet.as_ref().is_none_or(|wallet| {
                self.wallets
                    .get(chain)
                    .is_some_and(|wallets| wallets.contains(wallet))
            })
    }

    pub fn has_paused(&self) -> bool {
        let scope = self.effective_scope();
        self.wallets.iter().any(|(chain, wallets)| {
            !self.chain_active(chain) || wallets.iter().any(|wallet| !scope.matches(chain, wallet))
        })
    }
}

impl super::Portfolio {
    pub fn has_active_errors(&self) -> bool {
        self.errors.keys().any(|key| {
            let mut parts = key.split('/');
            let chain = parts.next().unwrap_or_default();
            let wallet = parts.next().unwrap_or_default();
            if !self.collection.wallets.contains_key(chain) {
                return true;
            }
            let scope = self.collection.effective_scope();
            self.collection.chain_active(chain)
                && (scope.wallet.is_none()
                    || scope.wallet.as_deref() == Some(wallet)
                    || matches!(wallet, "initial" | "RPC"))
        })
    }
}
