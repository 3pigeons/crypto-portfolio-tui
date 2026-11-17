//! Readers whose candidates depend on wallet discovery join after that stage.
//! Their independent calls still share ready rounds with one another.
use super::{ProtocolRead, discovery::CurvePool, vaults::VaultSpec};
use crate::{
    chains::evm::{
        Evm,
        bootstrap::Registry,
        network::Network,
        reconciliation::{SessionDiscovery, WalletActivity},
        rpc::Block,
    },
    scheduling,
};
use anyhow::Result;
use std::collections::BTreeSet;

pub(super) struct ReceiptClaims<'a> {
    pub activity: &'a [WalletActivity],
    pub vaults: &'a [VaultSpec],
    pub curves: &'a [CurvePool],
    pub inventory: &'a [BTreeSet<String>],
}

impl Evm {
    pub(super) async fn read_receipt_claims(
        &self,
        block: &Block,
        registry: &mut Registry,
        discovery: &mut SessionDiscovery,
        inputs: ReceiptClaims<'_>,
    ) -> Result<ProtocolRead> {
        let ReceiptClaims {
            activity,
            vaults,
            curves,
            inventory,
        } = inputs;
        let mut curve_session = discovery.clone();
        let mut convex_session = discovery.clone();
        let p = &self.config.protocols;
        let (mut result, vaults, curve, convex) = scheduling::parallel4(
            ("indexed Aave", async {
                if self.network == Network::Ethereum && (p.aave || p.spark || p.neverland) {
                    self.read_aave(block, registry, discovery).await
                } else {
                    Ok(ProtocolRead::default())
                }
            }),
            ("vault claims", self.read_vaults(vaults, block, discovery)),
            ("Curve claims", async {
                if p.curve {
                    self.read_curve(curves, inventory, block, &mut curve_session, activity)
                        .await
                } else {
                    Ok(ProtocolRead::default())
                }
            }),
            ("Convex claims", async {
                if p.convex {
                    self.read_convex(block, &mut convex_session, activity).await
                } else {
                    Ok(ProtocolRead::default())
                }
            }),
        )
        .await?;
        if p.curve {
            discovery.receipts = curve_session.receipts;
            discovery.curve_claims = curve_session.curve_claims;
            discovery.curve_candidates = curve_session.curve_candidates;
        }
        if p.convex {
            discovery.convex_pools = convex_session.convex_pools;
            discovery.convex_positions = convex_session.convex_positions;
            discovery.convex_candidates = convex_session.convex_candidates;
            discovery.convex_reward_candidates = convex_session.convex_reward_candidates;
        }
        for read in [vaults, curve, convex] {
            result.extend(read);
        }
        Ok(result)
    }
}
