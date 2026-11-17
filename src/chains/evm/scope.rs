//! Wallet-local identity checkpoints cannot share positional arrays with the
//! all-wallet reader. Transport admission and immutable catalogs can be shared.
use super::{Evm, reconciliation::SessionDiscovery};
use crate::tracker::ChainAdapter;
use std::sync::Arc;

impl Evm {
    pub(super) fn wallet_reader(&self, wallet: &str) -> Option<Arc<dyn ChainAdapter>> {
        let mut reader = self.clone();
        reader
            .config
            .wallets
            .retain(|configured| configured.address == wallet);
        if reader.config.wallets.is_empty() {
            return None;
        }
        reader.discovery = Arc::new(tokio::sync::Mutex::new(SessionDiscovery::default()));
        Some(Arc::new(reader))
    }
}
