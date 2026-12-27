//! Shared worker intent. A queued snapshot activates any missing chains.
use crate::model::collection::CollectionScope;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default)]
pub(super) struct Control {
    pub scope: CollectionScope,
    pub refresh: u64,
    pub snapshot: Option<BTreeSet<String>>,
}
impl Control {
    pub fn target(&self, chain: &str, wallets: &[String]) -> Option<WorkerScope> {
        let scope = self.scope.for_chain(chain, self.snapshot.as_ref());
        if scope
            .chain
            .as_deref()
            .is_some_and(|selected| selected != chain)
            || scope
                .wallet
                .as_ref()
                .is_some_and(|wallet| !wallets.contains(wallet))
        {
            return None;
        }
        Some(WorkerScope {
            wallet: scope.wallet.clone(),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct WorkerScope {
    pub wallet: Option<String>,
}
