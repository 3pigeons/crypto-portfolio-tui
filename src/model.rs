pub mod collection;
mod publication;

use jiff::Timestamp;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Position {
    pub id: String,
    pub name: String,
    pub mint: Option<String>,
    pub amount: Option<Decimal>,
    /// On-chain account addresses contributing to this position.
    pub accounts: Vec<String>,
    /// Protocol principal, fees, collateral and debt, each priced by its own mint.
    pub components: Vec<AssetComponent>,
    /// A known claim whose conversion cannot yet be valued safely.
    pub valuation_error: Option<String>,
    pub assets_usd: Option<Decimal>,
    pub debt_usd: Option<Decimal>,
    pub net_usd: Option<Decimal>,
    pub price_usd: Option<Decimal>,
    pub price_slot: Option<u64>,
    pub price_source: Option<String>,
    pub details: String,
    pub ignored: bool,
    pub trust: Option<TokenTrust>,
    pub ltv: Option<Decimal>,
    pub liquidation_ltv: Option<Decimal>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetComponent {
    pub mint: String,
    pub symbol: String,
    pub amount: Decimal,
    pub kind: String,
    pub trust: TokenTrust,
    pub price_usd: Option<Decimal>,
    pub price_slot: Option<u64>,
    pub price_source: Option<String>,
    pub value_usd: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenTrust {
    Native,
    Verified,
    /// Listed by the exchange; not an independent token audit.
    Listed,
    UserAllowed,
    Unverified,
    Suspicious,
}

impl TokenTrust {
    pub fn accepted(self) -> bool {
        matches!(
            self,
            Self::Native | Self::Verified | Self::Listed | Self::UserAllowed
        )
    }
}

impl Position {
    pub fn accepted(&self) -> bool {
        !self.ignored && self.trust.is_none_or(TokenTrust::accepted)
    }
}

impl SourceSnapshot {
    /// Spot inventories are API-sourced wallet holdings, with no asserted RPC
    /// state point. Solana wallet batches can also have independent state slots.
    pub fn is_wallet(&self) -> bool {
        self.source == "Wallet" || self.source == "Spot"
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceSnapshot {
    pub chain: String,
    pub wallet: String,
    pub label: String,
    pub source: String,
    pub cursor: u64,
    /// Actual shared RPC state point; None for API data or multi-slot RPC reads.
    pub state_cursor: Option<u64>,
    pub fetched_at: Timestamp,
    pub positions: Vec<Position>,
    pub notices: Vec<String>,
    pub freshness: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Portfolio {
    pub collection: collection::CollectionStatus,
    /// Session-only publication counters let queued captures wait for the
    /// refreshes already in flight, even when they return the same block.
    #[serde(skip)]
    pub refresh_generations: BTreeMap<String, u64>,
    pub chains: BTreeMap<String, ChainStatus>,
    pub sources: BTreeMap<String, SourceSnapshot>,
    pub errors: BTreeMap<String, String>,
    pub history: VecDeque<Arc<HistorySample>>,
    pub asset_series: BTreeMap<String, AssetSeries>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AssetSeries {
    pub label: String,
    /// Allocated once on first appearance; never recycled or reordered.
    pub color_index: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistorySample {
    pub at: Timestamp,
    pub total_usd: Decimal,
    pub assets: BTreeMap<String, Decimal>,
    pub partial: bool,
    /// Contributions remain separate so chart filters work for past refreshes.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub wallets: BTreeMap<String, WalletHistory>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct WalletHistory {
    pub assets: BTreeMap<String, Decimal>,
    pub partial: bool,
}

pub fn asset_key(source: &SourceSnapshot, position: &Position) -> String {
    match &position.mint {
        Some(mint) => format!("{}/token/{mint}", source.chain),
        None => format!(
            "{}/protocol/{}/{}",
            source.chain, source.source, position.id
        ),
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ChainStatus {
    pub cursor: Option<u64>,
    pub snapshot_cursor: Option<u64>,
    pub last_head_at: Option<Timestamp>,
    pub next_refresh_cursor: Option<u64>,
    pub refreshing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<crate::scheduling::collection::Progress>,
}

#[derive(Serialize)]
pub struct SnapshotOutput<'a> {
    pub priced_net_worth_usd: Decimal,
    pub unpriced_positions: usize,
    pub unverified_positions: usize,
    pub partial: bool,
    #[serde(flatten)]
    pub portfolio: &'a Portfolio,
}

impl Portfolio {
    pub fn output(&self) -> SnapshotOutput<'_> {
        SnapshotOutput {
            priced_net_worth_usd: self.total(),
            unpriced_positions: self.unpriced(),
            unverified_positions: self.unverified(),
            partial: self.incomplete(),
            portfolio: self,
        }
    }
    pub fn total(&self) -> Decimal {
        self.sources
            .values()
            .flat_map(|s| &s.positions)
            .filter(|p| p.accepted())
            .filter_map(|p| p.net_usd)
            .sum()
    }

    pub fn unpriced(&self) -> usize {
        self.sources
            .values()
            .flat_map(|s| &s.positions)
            .filter(|p| p.accepted() && p.net_usd.is_none())
            .count()
    }

    pub fn unverified(&self) -> usize {
        self.sources
            .values()
            .flat_map(|s| &s.positions)
            .filter(|p| !p.ignored && p.trust.is_some_and(|t| !t.accepted()))
            .count()
    }

    pub fn incomplete(&self) -> bool {
        !self.errors.is_empty()
            || self.unpriced() > 0
            || self.sources.values().any(|s| !s.notices.is_empty())
    }

    pub fn apply(&mut self, key: String, result: anyhow::Result<SourceSnapshot>) {
        match result {
            Ok(snapshot) => {
                self.sources.insert(key.clone(), snapshot);
                self.errors.remove(&key);
            }
            Err(error) => {
                self.errors.insert(key, format!("{error:#}"));
            }
        }
    }

    pub fn sample(&mut self) {
        // A failed refresh does not create a new bar. Coverage notices and missing
        // prices still allow a visibly partial bar of the known priced portfolio.
        if self.sources.is_empty() || self.has_active_errors() {
            return;
        }
        let mut assets = BTreeMap::new();
        let mut wallets = BTreeMap::<String, WalletHistory>::new();
        for source in self.sources.values() {
            let wallet = wallets
                .entry(format!("{}/{}", source.chain, source.wallet))
                .or_default();
            wallet.partial |= !source.notices.is_empty()
                || source
                    .positions
                    .iter()
                    .any(|position| position.accepted() && position.net_usd.is_none());
            for position in source.positions.iter().filter(|p| p.accepted()) {
                let Some(value) = position.net_usd else {
                    continue;
                };
                let key = asset_key(source, position);
                if !self.asset_series.contains_key(&key) {
                    let color_index = self.asset_series.len();
                    let label = if position.mint.is_some() {
                        position.name.clone()
                    } else {
                        format!("{}/{}", source.source, position.name)
                    };
                    self.asset_series
                        .insert(key.clone(), AssetSeries { label, color_index });
                }
                *wallet.assets.entry(key.clone()).or_default() += value;
                *assets.entry(key).or_insert(Decimal::ZERO) += value;
            }
        }
        self.history.push_back(Arc::new(HistorySample {
            at: Timestamp::now(),
            total_usd: self.total(),
            assets,
            partial: self.incomplete(),
            wallets,
        }));
        if self.history.len() > 3600 {
            self.history.pop_front();
        }
    }
}

pub fn decimal(value: &serde_json::Value) -> anyhow::Result<Decimal> {
    use anyhow::Context;
    let text = value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string());
    text.parse()
        .or_else(|_| Decimal::from_scientific(&text))
        .context("Invalid decimal in upstream response")
}

pub fn optional_decimal(value: &serde_json::Value) -> anyhow::Result<Option<Decimal>> {
    if value.is_null() {
        Ok(None)
    } else {
        decimal(value).map(Some)
    }
}
