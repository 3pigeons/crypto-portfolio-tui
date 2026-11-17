//! Chain-neutral activity records shared by readers, the cache and UI.
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum TransactionStatus {
    Success,
    Failed,
    #[default]
    Unknown,
}
impl TransactionStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Success => "Success",
            Self::Failed => "Failed",
            Self::Unknown => "Unknown",
        }
    }
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TransactionDetails {
    /// A list supplied basic metadata; Enter can still load full execution details.
    #[serde(default)]
    pub incomplete: bool,
    pub fee: Option<String>,
    pub wallet_signed: Option<bool>,
    pub programs: Vec<String>,
    pub balance_changes: Vec<String>,
    pub error: Option<String>,
    /// Action parameters or ledger metadata, not inferred balance changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transaction {
    pub signature: String,
    /// Execution slot/block; ledger-only events do not invent a block number.
    #[serde(default)]
    pub slot: Option<u64>,
    pub block_offset: Option<u32>,
    pub at: Option<Timestamp>,
    pub status: TransactionStatus,
    pub summary: String,
    pub details: Option<TransactionDetails>,
}
impl Transaction {
    pub fn needs_details(&self) -> bool {
        self.details
            .as_ref()
            .is_none_or(|details| details.incomplete)
    }

    /// Keep completed detail lookups when a later list contains only metadata.
    pub fn reuse_details_from(&mut self, previous: Option<&Self>) {
        if !self.needs_details() {
            return;
        }
        let Some(previous) = previous.filter(|old| !old.needs_details()) else {
            return;
        };
        let enrich = self
            .details
            .as_ref()
            .is_some_and(|details| details.incomplete);
        self.details.clone_from(&previous.details);
        if enrich {
            self.slot = previous.slot.or(self.slot);
            self.block_offset = previous.block_offset.or(self.block_offset);
            self.summary.clone_from(&previous.summary);
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WalletActivity {
    pub chain: String,
    pub wallet: String,
    pub label: String,
    pub fetched_at: Option<Timestamp>,
    pub transactions: Vec<Transaction>,
    pub error: Option<String>,
}
impl WalletActivity {
    pub fn key(&self) -> String {
        format!("{}/{}", self.chain, self.wallet)
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ActivityData {
    pub wallets: BTreeMap<String, WalletActivity>,
    #[serde(skip)]
    pub cache_error: Option<String>,
}
/// Limit untrusted memos and upstream descriptions before displaying them.
pub fn display_text(text: &str, limit: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(limit)
        .collect()
}
