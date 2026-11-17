//! Standard log queries retain wallet filters and narrow contract scope where
//! recurring discovery only consumes v4 NFT transfers.
use super::Evm;
use crate::chains::evm::{network::Network, rpc::RpcError};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(super) fn range_rejected(error: &anyhow::Error) -> bool {
    // Explicit query-limit / parameter rejections can require single-block
    // requests, including structured HTTP 400 RPC errors. A bare HTTP or
    // transport failure does not establish that capability.
    error
        .downcast_ref::<RpcError>()
        .is_some_and(|error| error.range_rejected)
}
impl Evm {
    pub(super) fn nft_only_reconciliation(&self) -> bool {
        // These readers refresh ERC-20 balances and protocol quantities directly.
        // Ethereum uses transfer/staking events for indexed receipt candidates;
        // Monad retains its separately validated MIP-16 query path.
        !matches!(self.network, Network::Ethereum | Network::Monad)
    }

    pub(super) async fn wallet_logs(
        &self,
        from: u64,
        to: u64,
        topics: &Value,
    ) -> Result<Vec<Value>> {
        let mut filter = json!({
            "fromBlock": format!("0x{from:x}"),
            "toBlock": format!("0x{to:x}"),
            "topics": topics,
        });
        if self.nft_only_reconciliation() {
            filter["address"] = json!(self.network.v4_manager());
        }
        let value = self.rpc("eth_getLogs", json!([filter])).await?;
        let logs = value.as_array().context("Invalid wallet activity logs")?;
        ensure!(
            logs.len() <= 100_000,
            "Wallet activity log response exceeds bound"
        );
        Ok(logs.clone())
    }
}
