//! Wallet token inventory supplies identities. Balances are read from RPC.
use crate::{chains::evm::Evm, scheduling::Endpoint};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct WalletIndex {
    pub tokens: BTreeSet<String>,
    pub tokens_complete: bool,
    pub notices: Vec<String>,
}

impl Evm {
    pub(in crate::chains::evm) fn wallet_event_endpoint() -> Endpoint {
        Endpoint::with_lanes(5, ["events"])
    }

    pub(in crate::chains::evm) fn receipt_is_candidate(
        &self,
        discovery: &crate::chains::evm::reconciliation::SessionDiscovery,
        wallet: usize,
        contract: &str,
    ) -> bool {
        // Other EVM chains use batched canonical receipt checks. They do not
        // depend on Ethereum-only token/staking indexers for coverage.
        if self.network != crate::chains::evm::network::Network::Ethereum {
            return true;
        }
        // A receipt newly added to an on-chain directory can predate the
        // inventory's transfer checkpoint. Check new directory entries once.
        (!discovery.tracked_contracts.is_empty() && !discovery.tracked_contracts.contains(contract))
            || discovery
                .wallet_tokens
                .get(wallet)
                .is_some_and(|tokens| tokens.contains(contract))
            || self
                .config
                .tokens
                .extra
                .iter()
                .any(|token| token.eq_ignore_ascii_case(contract))
            || self
                .filter
                .include
                .iter()
                .any(|token| token.eq_ignore_ascii_case(contract))
            || self
                .filter
                .allow
                .iter()
                .any(|token| token.eq_ignore_ascii_case(contract))
    }

    pub(super) async fn bootstrap_wallet_indexes(&self) -> Vec<WalletIndex> {
        if self.network != crate::chains::evm::network::Network::Ethereum {
            return self
                .config
                .wallets
                .iter()
                .map(|_| WalletIndex::default())
                .collect();
        }
        let p = &self.config.protocols;
        if !(p.curve || p.convex || p.pendle || p.aave || p.spark || p.maple || p.fluid) {
            return Vec::new();
        }
        let requests = self.config.wallets.iter().map(|wallet| async {
            match self.bootstrap_wallet_inventory(&wallet.address).await {
                Ok(tokens) => WalletIndex { tokens, tokens_complete: true, notices: Vec::new() },
                Err(error) => WalletIndex {
                    notices: vec![format!("Wallet receipt discovery incomplete for {}: token inventory unavailable or inconsistent ({error:#})", wallet.address)],
                    ..Default::default()
                },
            }
        });
        crate::scheduling::ordered(1, requests).await
    }
}
