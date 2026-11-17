//! Stable coverage identities distinguish missing valuations from price moves.
//! Values, balances, source ages and changing block numbers are not identities.
use super::{SavedSnapshot, SnapshotPoint};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CoverageMetadata {
    pub wallets: BTreeSet<String>,
    pub unpriced_holdings: BTreeSet<String>,
    pub failed_sources: BTreeSet<String>,
    pub warnings: BTreeSet<String>,
}
impl CoverageMetadata {
    pub fn from_snapshot(snapshot: &SavedSnapshot) -> Self {
        let mut coverage = Self::default();
        for source in snapshot.sources.values() {
            let wallet = format!("{}/{}", source.chain, source.wallet);
            coverage.wallets.insert(wallet.clone());
            for position in source
                .positions
                .iter()
                .filter(|p| p.accepted() && p.net_usd.is_none())
            {
                let identity = format!("{wallet}/{}/{}", source.source, position.id);
                coverage.unpriced_holdings.insert(identity.clone());
                for leg in position.components.iter().filter(|c| c.value_usd.is_none()) {
                    coverage
                        .unpriced_holdings
                        .insert(format!("{identity}/{}/{}", leg.mint, leg.kind));
                }
            }
            for notice in &source.notices {
                coverage.warnings.insert(format!(
                    "{wallet}/{}: {}",
                    source.source,
                    normalize_notice(notice)
                ));
            }
        }
        coverage
            .failed_sources
            .extend(snapshot.errors.keys().cloned());
        coverage
    }
}

impl SavedSnapshot {
    /// Populate old version-1 files in memory. Their bytes and recorded totals
    /// remain untouched, and subsequent archive reloads reuse the cached result.
    pub fn populate_coverage(&mut self) {
        if self.point.coverage.is_none() {
            self.point.coverage = Some(CoverageMetadata::from_snapshot(self));
        }
    }
}

pub fn changes(previous: &SnapshotPoint, current: &SnapshotPoint) -> Vec<&'static str> {
    let mut result = Vec::new();
    let rich = previous.coverage.as_ref().zip(current.coverage.as_ref());
    if previous.wallet_count != current.wallet_count
        || rich.is_some_and(|(a, b)| a.wallets != b.wallets)
    {
        result.push("wallet coverage changed");
    }
    // Compare configured/loaded chain membership, not their moving cursors.
    let chain_set = |point: &SnapshotPoint| {
        point
            .chains
            .iter()
            .map(|(chain, state)| (chain.clone(), state.source_count > 0))
            .collect::<BTreeSet<_>>()
    };
    if chain_set(previous) != chain_set(current) {
        result.push("chain coverage changed");
    }
    if previous.unpriced_positions != current.unpriced_positions
        || rich.is_some_and(|(a, b)| a.unpriced_holdings != b.unpriced_holdings)
    {
        result.push("unpriced holdings changed");
    }
    if previous.source_errors != current.source_errors
        || rich.is_some_and(|(a, b)| a.failed_sources != b.failed_sources)
    {
        result.push("source availability changed");
    }
    if previous.coverage_notices != current.coverage_notices
        || rich.is_some_and(|(a, b)| a.warnings != b.warnings)
    {
        result.push("source coverage notes changed");
    }
    if result.is_empty() && previous.partial != current.partial {
        result.push("valuation coverage changed");
    }
    result
}

fn normalize_notice(notice: &str) -> String {
    notice
        .split_whitespace()
        .map(|word| {
            let core = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
            let number =
                |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.');
            if number(core) {
                return "<number>".to_owned();
            }
            for unit in ["ms", "seconds", "secs", "s"] {
                if let Some(value) = core.strip_suffix(unit)
                    && number(value)
                {
                    return format!("<age>{unit}");
                }
            }
            word.to_owned()
        })
        .collect::<Vec<_>>()
        .join(" ")
}
