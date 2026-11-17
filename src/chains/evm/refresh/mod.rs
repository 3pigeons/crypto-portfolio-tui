//! A refresh is one transaction: collect, construct, quote, validate, value,
//! then commit discovery. Failure retains the preceding published snapshot.
mod collect;
mod positions;
mod pricing;
use super::{Evm, bootstrap::Registry, prices::Price, rpc::Block};
use crate::model::SourceSnapshot;
use alloy_primitives::U256;
use anyhow::{Result, ensure};
use std::collections::BTreeMap;

struct Holding {
    wallet: usize,
    address: String,
    raw: U256,
}
#[derive(Default)]
pub(super) struct Metadata {
    pub decimals: Option<u8>,
    pub symbol: Option<String>,
}

struct CollectedPositions {
    sources: Vec<SourceSnapshot>,
    metadata: BTreeMap<String, Metadata>,
    protocol_prices: BTreeMap<String, Price>,
}
impl Evm {
    pub(super) async fn refresh_snapshot(&self, cursor: u64) -> Result<Vec<SourceSnapshot>> {
        self.ensure_network().await?;
        let (registry, block) = crate::scheduling::settle(
            ("token registry", self.registry()),
            ("snapshot header", self.block(cursor)),
        )
        .await;
        let block = block?;
        let mut registry: Registry = (*registry).clone();
        let mut committed_discovery = self.discovery.lock().await;
        let mut discovery = committed_discovery.clone();
        crate::scheduling::collection::stage("Reading balances and positions");
        let (mut collected, prices) = self
            .collect_at_block(&block, &mut registry, &mut discovery)
            .await?;
        crate::scheduling::collection::stage("Validating snapshot");
        self.validate_snapshot_block(&block).await?;
        self.value_positions(&mut collected, &prices);
        crate::scheduling::collection::check()?;
        discovery.commit_at(&block);
        *committed_discovery = discovery;
        Ok(collected.sources)
    }
    async fn validate_snapshot_block(&self, block: &Block) -> Result<()> {
        let canonical = self.block(block.number).await?;
        ensure!(
            canonical.hash == block.hash,
            "EVM block changed during refresh; retaining the previous snapshot"
        );
        Ok(())
    }
}
