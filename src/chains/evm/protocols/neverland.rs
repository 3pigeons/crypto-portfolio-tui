//! Neverland's canonical static-nToken factory supplies identities. ERC-4626
//! balances and interest-accrued conversions use the shared same-block reader.
use super::{address, call, decode, vaults::VaultSpec};
use crate::chains::{
    evm::{Evm, rpc::Block},
    monad::deployments,
};
use alloy_primitives::Address;
use alloy_sol_types::sol;
use anyhow::{Result, ensure};
use std::collections::BTreeSet;

sol! {
    interface StaticNTokenFactory {
        function POOL() external view returns (address);
        function getStaticATokens() external view returns (address[] memory);
    }
    interface StaticNToken {
        function POOL() external view returns (address);
    }
}

impl Evm {
    pub(super) async fn discover_neverland_wrappers(
        &self,
        block: &Block,
    ) -> Result<Vec<VaultSpec>> {
        let factory = deployments::NEVERLAND_WRAPPER_FACTORY;
        let roots = self
            .multicall(
                &[
                    call(factory, StaticNTokenFactory::POOLCall {})?,
                    call(factory, StaticNTokenFactory::getStaticATokensCall {})?,
                ],
                block,
            )
            .await?;
        let pool = decode::<StaticNTokenFactory::POOLCall>(&roots[0])?;
        ensure!(
            address(pool) == deployments::NEVERLAND_MARKETS[0].pool,
            "Neverland wrapper factory pool mismatch"
        );
        let wrappers = decode::<StaticNTokenFactory::getStaticATokensCall>(&roots[1])?;
        ensure!(
            wrappers.len() <= 128,
            "Neverland wrapper directory is oversized"
        );
        let mut seen = BTreeSet::new();
        let mut calls = Vec::new();
        for wrapper in &wrappers {
            ensure!(
                *wrapper != Address::ZERO && seen.insert(*wrapper),
                "Invalid/duplicate Neverland wrapper"
            );
            calls.push(call(&address(*wrapper), StaticNToken::POOLCall {})?);
        }
        let identities = self.multicall(&calls, block).await?;
        let mut vaults = Vec::new();
        for (wrapper, identity) in wrappers.into_iter().zip(identities) {
            ensure!(
                decode::<StaticNToken::POOLCall>(&identity)? == pool,
                "Neverland wrapper pool mismatch"
            );
            let wrapper = address(wrapper);
            vaults.push(VaultSpec::new(
                &wrapper,
                "Neverland",
                format!("Wrapped supply {}…{}", &wrapper[..8], &wrapper[38..]),
            ));
        }
        Ok(vaults)
    }
}
