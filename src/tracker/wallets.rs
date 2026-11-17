//! Per-wallet readers retain their own discovery checkpoint. They share their
//! parent adapter's transport budgets and immutable bootstrap metadata.
use super::ChainAdapter;
use std::{collections::BTreeMap, sync::Arc};

pub(super) struct WalletReaders {
    all: Arc<dyn ChainAdapter>,
    selected: BTreeMap<String, Arc<dyn ChainAdapter>>,
}
impl WalletReaders {
    pub fn new(all: Arc<dyn ChainAdapter>) -> Self {
        Self {
            all,
            selected: BTreeMap::new(),
        }
    }
    pub fn get(&mut self, wallet: Option<&str>) -> Option<Arc<dyn ChainAdapter>> {
        let Some(wallet) = wallet else {
            return Some(self.all.clone());
        };
        if !self.selected.contains_key(wallet) {
            self.selected
                .insert(wallet.into(), self.all.for_wallet(wallet)?);
        }
        self.selected.get(wallet).cloned()
    }
}
