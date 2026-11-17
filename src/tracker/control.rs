//! Shared worker intent. A snapshot temporarily overrides navigation without
//! changing the user's selected scope.
use crate::model::collection::{CollectionScope, SnapshotRefresh};

#[derive(Clone, Debug, Default)]
pub(super) struct Control {
    pub scope: CollectionScope,
    pub refresh: u64,
    pub snapshot: Option<SnapshotRefresh>,
    pub snapshot_sequence: u64,
}
impl Control {
    pub fn target(&self, chain: &str, wallets: &[String]) -> Option<WorkerScope> {
        if let Some(snapshot) = &self.snapshot {
            return (!snapshot.completed.contains(chain)).then_some(WorkerScope {
                wallet: None,
                snapshot: Some(snapshot.id),
            });
        }
        if self
            .scope
            .chain
            .as_deref()
            .is_some_and(|selected| selected != chain)
            || self
                .scope
                .wallet
                .as_ref()
                .is_some_and(|wallet| !wallets.contains(wallet))
        {
            return None;
        }
        Some(WorkerScope {
            wallet: self.scope.wallet.clone(),
            snapshot: None,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct WorkerScope {
    pub wallet: Option<String>,
    pub snapshot: Option<u64>,
}
