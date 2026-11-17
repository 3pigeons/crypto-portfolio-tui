//! Explicit durable observations. No refresh, timer or price update writes here.
pub mod allocation;
mod archive;
pub mod coverage;
mod pending;
mod store;
pub use archive::SnapshotArchive;
pub use pending::PendingSnapshot;
pub use store::SnapshotStore;

use crate::model::{Portfolio, SourceSnapshot};
use anyhow::{Result, ensure};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: u32 = 1;
pub(super) const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChainObservation {
    pub state_cursor: Option<u64>,
    pub oldest_source_at: Option<Timestamp>,
    pub newest_source_at: Option<Timestamp>,
    pub source_count: usize,
}

/// The historical graph reads this small projection; complete holdings remain in
/// the same file so later inspection does not require refetching old prices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapshotPoint {
    pub schema_version: u32,
    pub id: String,
    pub captured_at: Timestamp,
    pub label: Option<String>,
    pub net_worth_usd: Decimal,
    pub partial: bool,
    pub unpriced_positions: usize,
    pub unverified_positions: usize,
    pub wallet_count: usize,
    pub source_errors: usize,
    pub coverage_notices: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<coverage::CoverageMetadata>,
    pub chains: BTreeMap<String, ChainObservation>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SavedSnapshot {
    #[serde(flatten)]
    pub point: SnapshotPoint,
    pub sources: BTreeMap<String, SourceSnapshot>,
    pub errors: BTreeMap<String, String>,
}

impl SavedSnapshot {
    pub fn capture(portfolio: &Portfolio, label: Option<String>, at: Timestamp) -> Result<Self> {
        ensure!(
            !portfolio.sources.is_empty(),
            "No portfolio sources are available to snapshot"
        );
        if let Some(label) = &label {
            ensure!(
                label.chars().count() <= 200 && !label.chars().any(char::is_control),
                "Snapshot labels must have at most 200 characters and no control characters"
            );
        }
        let chain_names: BTreeSet<_> = portfolio
            .chains
            .keys()
            .cloned()
            .chain(portfolio.sources.values().map(|s| s.chain.clone()))
            .collect();
        let chains: BTreeMap<_, _> = chain_names
            .into_iter()
            .map(|chain| {
                let sources: Vec<_> = portfolio
                    .sources
                    .values()
                    .filter(|s| s.chain == chain)
                    .collect();
                let observation = ChainObservation {
                    state_cursor: portfolio.chains.get(&chain).and_then(|s| s.snapshot_cursor),
                    oldest_source_at: sources.iter().map(|s| s.fetched_at).min(),
                    newest_source_at: sources.iter().map(|s| s.fetched_at).max(),
                    source_count: sources.len(),
                };
                (chain, observation)
            })
            .collect();
        let missing_chain = chains.values().any(|c| c.source_count == 0);
        let point = SnapshotPoint {
            schema_version: SCHEMA_VERSION,
            id: String::new(), // Assigned by the store when this observation is published.
            captured_at: at,
            label: label.filter(|label| !label.is_empty()),
            net_worth_usd: portfolio.total(),
            partial: portfolio.incomplete() || missing_chain,
            unpriced_positions: portfolio.unpriced(),
            unverified_positions: portfolio.unverified(),
            wallet_count: portfolio
                .sources
                .values()
                .map(|s| (&s.chain, &s.wallet))
                .collect::<BTreeSet<_>>()
                .len(),
            source_errors: portfolio.errors.len(),
            coverage_notices: portfolio.sources.values().map(|s| s.notices.len()).sum(),
            coverage: None,
            chains,
        };
        let mut snapshot = Self {
            point,
            sources: portfolio.sources.clone(),
            errors: portfolio.errors.clone(),
        };
        snapshot.populate_coverage();
        Ok(snapshot)
    }
}
