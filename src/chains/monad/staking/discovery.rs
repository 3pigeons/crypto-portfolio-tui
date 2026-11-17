//! Wallet-scoped current delegation enumeration. No historical log scan.
use super::abi::Staking;
use crate::chains::{
    evm::{
        Evm,
        protocols::{call, decode},
        rpc::Block,
    },
    monad::deployments::STAKING,
};
use alloy_primitives::Address;
use anyhow::{Result, ensure};
use std::collections::BTreeSet;

pub(super) async fn validators(engine: &Evm, block: &Block, owner: Address) -> Result<Vec<u64>> {
    let mut start = 0;
    let mut cursors = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for page in 0..32 {
        let result = engine
            .multicall(
                &[call(
                    STAKING,
                    Staking::getDelegationsCall {
                        delegator: owner,
                        startValId: start,
                    },
                )?],
                block,
            )
            .await?;
        let ids = decode::<Staking::getDelegationsCall>(&result[0])?;
        ensure!(
            ids.valIds.len() <= 100,
            "Monad staking delegation page exceeds limit"
        );
        for id in ids.valIds {
            ensure!(
                id > 0 && id != u64::MAX && seen.insert(id),
                "Invalid or repeated Monad staking validator"
            );
        }
        ensure!(
            seen.len() <= engine.config.protocols.max_positions_per_wallet,
            "Monad staking identities exceed max_positions_per_wallet"
        );
        if ids.isDone {
            return Ok(seen.into_iter().collect());
        }
        ensure!(
            page < 31
                && ids.nextValId > 0
                && !seen.contains(&ids.nextValId)
                && cursors.insert(ids.nextValId),
            "Monad staking pagination did not complete"
        );
        start = ids.nextValId;
    }
    unreachable!("Incomplete pagination is rejected on the last page")
}
