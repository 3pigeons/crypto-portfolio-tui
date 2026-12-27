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

    pub(crate) fn for_chain(&self, chain: &str, snapshot: Option<&BTreeSet<String>>) -> &Self {
        if snapshot.is_some_and(|waiting| waiting.contains(chain)) {
            &Self {
                chain: None,
                wallet: None,
            }
        } else {
            self
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CollectionStatus {
    pub scope: CollectionScope,
    pub wallets: BTreeMap<String, Vec<String>>,
    pub snapshot: Option<BTreeSet<String>>,
}
impl CollectionStatus {
    pub fn effective_scope(&self, chain: &str) -> &CollectionScope {
        self.scope.for_chain(chain, self.snapshot.as_ref())
    }

    pub fn chain_active(&self, chain: &str) -> bool {
        let scope = self.effective_scope(chain);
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
        self.wallets.iter().any(|(chain, wallets)| {
            let scope = self.effective_scope(chain);
            !self.chain_active(chain) || wallets.iter().any(|wallet| !scope.matches(chain, wallet))
        })
    }
}

impl super::Portfolio {
    /// A published source counts as a reading even when it has no positions.
    pub fn chains_without_balances(&self) -> BTreeSet<String> {
        let mut loaded = BTreeMap::<&str, BTreeSet<&str>>::new();
        for source in self.sources.values() {
            loaded
                .entry(&source.chain)
                .or_default()
                .insert(&source.wallet);
        }
        self.chains
            .keys()
            .filter(|chain| {
                loaded.get(chain.as_str()).is_none_or(|read| {
                    self.collection.wallets.get(*chain).is_some_and(|wallets| {
                        wallets.iter().any(|wallet| !read.contains(wallet.as_str()))
                    })
                })
            })
            .cloned()
            .collect()
    }

    pub fn has_active_errors(&self) -> bool {
        self.errors.keys().any(|key| {
            let mut parts = key.split('/');
            let chain = parts.next().unwrap_or_default();
            let wallet = parts.next().unwrap_or_default();
            if !self.collection.wallets.contains_key(chain) {
                return true;
            }
            let scope = self.collection.effective_scope(chain);
            self.collection.chain_active(chain)
                && (scope.wallet.is_none()
                    || scope.wallet.as_deref() == Some(wallet)
                    || matches!(wallet, "initial" | "RPC"))
        })
    }
}
