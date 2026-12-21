//! Every EVM chain shares one canonical read-round scope. Readers retain their
//! own dependencies and validation; transport chunks execute serially.
use super::{ProtocolRead, claims::ReceiptClaims};
use crate::{
    chains::evm::{
        Evm,
        bootstrap::Registry,
        reconciliation::{SessionDiscovery, WalletActivity},
        rpc::{BatchedMulticalls, Block},
    },
    scheduling,
};
use anyhow::Result;
use std::collections::BTreeSet;

impl Evm {
    pub(in crate::chains::evm) async fn read_protocols(
        &self,
        block: &Block,
        registry: &mut Registry,
        discovery: &mut SessionDiscovery,
        activity: &[WalletActivity],
    ) -> Result<ProtocolRead> {
        let batches = scheduling::ReadBatch::default();
        let mut reader = self.clone();
        reader.multicall_batch = Some(BatchedMulticalls {
            reads: batches.clone(),
            number: block.number,
            hash: block.hash,
        });
        batches
            .run(
                reader.read_protocol_stages(block, registry, discovery, activity),
                |calls| async move { self.execute_multicall(&calls, block).await },
            )
            .await
    }

    async fn read_protocol_stages(
        &self,
        block: &Block,
        registry: &mut Registry,
        discovery: &mut SessionDiscovery,
        activity: &[WalletActivity],
    ) -> Result<ProtocolRead> {
        for (tokens, events) in discovery.wallet_tokens.iter_mut().zip(activity) {
            tokens.extend(events.transfers.iter().cloned());
        }
        let needed = discovery.receipts.is_none() || discovery.retry_wallet_discovery;
        // Catalog/index waits do not prevent the driver from dispatching ready
        // protocol reads. Identity changes join before dependent receipt claims.
        let convex_cold = discovery.convex_positions.is_none();
        let ((mut result, mut vaults), (curves, pendles), hints, convex) = scheduling::parallel4(
            (
                "independent readers",
                self.read_independent_protocols(block, registry, discovery, activity),
            ),
            ("protocol catalogs", self.read_protocol_catalogs()),
            ("wallet hints", self.bootstrap_wallet_hints(needed)),
            ("Convex bootstrap", async {
                if convex_cold {
                    self.bootstrap_convex_stakes(block).await
                } else {
                    Ok(None)
                }
            }),
        )
        .await?;
        let mut contracts = BTreeSet::new();
        if self.config.protocols.curve {
            contracts.extend(curves.iter().map(|pool| pool.lp.clone()));
        }
        if self.config.protocols.pendle {
            for market in &pendles {
                contracts.extend([
                    market.market.clone(),
                    market.pt.clone(),
                    market.yt.clone(),
                    market.sy.clone(),
                ]);
            }
        }
        let bootstrap_stakes = convex.map(|initial| {
            discovery.convex_pools = initial.pools;
            initial.stakes
        });
        let candidates = self.resolve_wallet_hints(hints, &curves, &pendles, registry, discovery);
        let (inventory, notices) = self
            .discover_wallet_contracts(&contracts, block, discovery, activity, &candidates)
            .await?;
        result.extend(
            self.read_receipt_claims(
                block,
                registry,
                discovery,
                ReceiptClaims {
                    activity,
                    vaults: &vaults,
                    curves: &curves,
                    inventory: &inventory,
                    convex_stakes: bootstrap_stakes.as_deref(),
                },
            )
            .await?,
        );
        result.notices.extend(notices);
        result
            .notices
            .extend(discovery.discovery_notices.iter().cloned());
        if self.config.protocols.morpho {
            self.discover_morpho_receipts(&result, &mut vaults, block)
                .await?;
        }
        self.expand_shared_receipts(&mut result, &vaults, &curves, registry, block)
            .await?;
        if self.config.protocols.pendle {
            self.read_pendle(
                &mut result,
                &pendles,
                &inventory,
                registry,
                block,
                discovery,
            )
            .await?;
        }
        self.expand_shared_receipts(&mut result, &vaults, &curves, registry, block)
            .await?;
        discovery
            .tracked_contracts
            .extend(result.receipts.iter().cloned());
        discovery
            .tracked_contracts
            .extend(registry.tokens.keys().cloned());
        Ok(result)
    }
}
