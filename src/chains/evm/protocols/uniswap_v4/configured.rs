//! Configured NFT IDs identify candidates, never balances or ownership. The
//! canonical count and ownerOf reads must prove the complete current inventory.
use super::PositionManagerV4;
use crate::chains::evm::{
    Evm,
    protocols::{call, decode},
    rpc::Block,
};
use alloy_primitives::{Address, U256};
use anyhow::Result;
use std::{collections::BTreeSet, str::FromStr};

impl Evm {
    pub(super) async fn seed_v4_hints(
        &self,
        ids: &mut [BTreeSet<U256>],
        counts: &[usize],
        cold: bool,
        block: &Block,
    ) -> Result<()> {
        let mut candidates = Vec::new();
        let mut calls = Vec::new();
        for (wallet, owner) in self.config.wallets.iter().enumerate() {
            if counts[wallet] == 0 || (!cold && ids[wallet].len() == counts[wallet]) {
                continue;
            }
            let Some((_, hints)) = self
                .config
                .protocols
                .uniswap_v4_nft_ids
                .iter()
                .find(|(address, _)| address.eq_ignore_ascii_case(&owner.address))
            else {
                continue;
            };
            let mut merged = ids[wallet].clone();
            for id in hints {
                merged.insert(U256::from_str(id)?);
            }
            // Both the cached inventory and configured per-wallet hints are
            // bounded. Excess activity falls back to the inventory service.
            if merged.len()
                > self
                    .config
                    .protocols
                    .max_positions_per_wallet
                    .saturating_mul(2)
            {
                continue;
            }
            for id in merged {
                candidates.push((wallet, id));
                let mut probe = call(
                    self.network.v4_manager(),
                    PositionManagerV4::ownerOfCall { tokenId: id },
                )?;
                // Nonexistent/burned IDs revert ownerOf. These are discovery
                // candidates; their failure must not revert the whole batch.
                probe.allowFailure = true;
                calls.push(probe);
            }
            ids[wallet].clear();
        }
        for ((wallet, id), result) in candidates
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            // A stale hint may have been burned or transferred. It contributes
            // nothing unless ownerOf succeeds and names this wallet at B.
            if let Ok(owner) = decode::<PositionManagerV4::ownerOfCall>(&result)
                && owner == Address::from_str(&self.config.wallets[wallet].address)?
            {
                ids[wallet].insert(id);
            }
        }
        Ok(())
    }
}
