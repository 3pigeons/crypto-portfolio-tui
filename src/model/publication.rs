//! Validate one incoming state batch before replacing its collection scope.
use super::{Portfolio, SourceSnapshot};
use std::collections::{BTreeMap, BTreeSet};

impl Portfolio {
    pub fn apply_batch(
        &mut self,
        chain: &str,
        results: Vec<(String, anyhow::Result<SourceSnapshot>)>,
    ) -> bool {
        self.apply_scoped_batch(chain, None, results)
    }

    /// Replace one validated collection scope, retaining paused wallets and
    /// their original freshness. Solana RPC chunks may observe different slots.
    pub fn apply_scoped_batch(
        &mut self,
        chain: &str,
        wallet: Option<&str>,
        results: Vec<(String, anyhow::Result<SourceSnapshot>)>,
    ) -> bool {
        let prefix = wallet
            .map(|wallet| format!("{chain}/{wallet}/"))
            .unwrap_or_else(|| format!("{chain}/"));
        if results.is_empty() {
            self.errors.insert(
                format!("{prefix}snapshot"),
                "No source results returned".into(),
            );
            return false;
        }
        if results.iter().any(|(_, result)| result.is_err()) {
            for (key, result) in results {
                if let Err(error) = result {
                    let key = if wallet.is_some() && !key.starts_with(&prefix) {
                        format!(
                            "{prefix}{}",
                            key.strip_prefix(&format!("{chain}/")).unwrap_or(&key)
                        )
                    } else {
                        key
                    };
                    self.errors.insert(key, format!("{error:#}"));
                }
            }
            return false;
        }
        let mut staged = BTreeMap::new();
        for (key, result) in results {
            let source = result.expect("checked source errors above");
            if source.chain != chain
                || wallet.is_some_and(|wallet| source.wallet != wallet)
                || wallet.is_some_and(|wallet| {
                    self.sources.get(&key).is_some_and(|previous| {
                        previous.chain != chain || previous.wallet != wallet
                    })
                })
                || staged.insert(key, source).is_some()
            {
                self.errors.insert(
                    format!("{prefix}snapshot"),
                    "Invalid or duplicate source in snapshot".into(),
                );
                return false;
            }
        }
        let wallet_slots: Vec<_> = staged
            .values()
            .filter(|s| s.source == "Wallet")
            .map(|s| s.state_cursor)
            .collect();
        let wallet_mismatch = wallet_slots
            .first()
            .is_some_and(|slot| slot.is_none() || wallet_slots.iter().any(|other| other != slot));
        if chain != "solana" && wallet_mismatch {
            self.errors.insert(
                format!("{prefix}snapshot"),
                "Wallet balances do not share one RPC state slot".into(),
            );
            return false;
        }
        let shared_slot = wallet_slots
            .first()
            .copied()
            .flatten()
            .or_else(|| staged.values().find_map(|s| s.state_cursor));
        let protocol_mismatch = staged
            .values()
            .filter_map(|s| s.state_cursor)
            .any(|slot| Some(slot) != shared_slot);
        if chain != "solana" && protocol_mismatch {
            self.errors.insert(
                format!("{prefix}snapshot"),
                "Wallet and on-chain protocol balances do not share one RPC state slot".into(),
            );
            return false;
        }
        let shared_slot = if wallet_mismatch || protocol_mismatch {
            None
        } else {
            shared_slot
        };
        self.sources.retain(|_, source| {
            source.chain != chain || wallet.is_some_and(|wallet| source.wallet != wallet)
        });
        self.sources.extend(staged);
        let generation = self.refresh_generations.entry(chain.into()).or_default();
        *generation = generation.saturating_add(1);
        self.chains.entry(chain.into()).or_default().snapshot_cursor = if wallet.is_none() {
            shared_slot
        } else {
            let slots: BTreeSet<_> = self
                .sources
                .values()
                .filter(|s| s.chain == chain)
                .filter_map(|s| s.state_cursor)
                .collect();
            let unknown_wallet = self.sources.values().any(|source| {
                source.chain == chain && source.source == "Wallet" && source.state_cursor.is_none()
            });
            (!unknown_wallet && slots.len() == 1).then(|| *slots.first().unwrap())
        };
        self.errors.retain(|key, _| !key.starts_with(&prefix));
        true
    }
}
