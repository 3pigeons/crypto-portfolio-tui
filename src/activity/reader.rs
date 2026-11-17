//! Reader contract independent of an explorer provider or chain implementation.
use super::Transaction;
use crate::tracker::ChainAdapter;
use anyhow::Result;
use async_trait::async_trait;
use std::sync::Arc;

#[async_trait]
pub trait ActivityReader: Send + Sync {
    async fn recent_transactions(&self, wallet: &str, limit: usize) -> Result<Vec<Transaction>>;
    async fn transaction_details(&self, _wallet: &str, _signature: &str) -> Result<Transaction> {
        anyhow::bail!("Transaction details are not supported on this chain")
    }
}

/// Reuse a live native adapter and its endpoint budget for on-demand history.
/// Construction is local; it performs no bootstrap, RPC or activity reads.
pub fn native_reader(adapter: Arc<dyn ChainAdapter>) -> Arc<dyn ActivityReader> {
    Arc::new(NativeReader(adapter))
}
struct NativeReader(Arc<dyn ChainAdapter>);
#[async_trait]
impl ActivityReader for NativeReader {
    async fn recent_transactions(&self, wallet: &str, limit: usize) -> Result<Vec<Transaction>> {
        self.0.recent_transactions(wallet, limit).await
    }
    async fn transaction_details(&self, wallet: &str, signature: &str) -> Result<Transaction> {
        self.0.transaction_details(wallet, signature).await
    }
}
