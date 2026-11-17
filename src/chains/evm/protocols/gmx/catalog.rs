//! Discover identities once, then reload only when canonical directory counts
//! change. Share quantities and pool composition are always read again at B.
use super::{
    Deployment,
    abi::{DataStore, Glv, GlvReader, Market, Reader},
    key,
};
use crate::chains::evm::{
    Evm,
    protocols::{address, call, decode},
    reconciliation::SessionDiscovery,
    rpc::Block,
};
use alloy_primitives::{Address, U256};
use anyhow::{Result, ensure};
use std::{collections::BTreeSet, str::FromStr};

const MAX_CATALOG: usize = 1000;
const PAGE_SIZE: usize = 100;

#[derive(Clone, Default)]
pub(crate) struct Catalog {
    pub markets: Vec<Market>,
    pub glvs: Vec<Glv>,
}

impl Evm {
    pub(super) async fn refresh_gmx_catalog(
        &self,
        deployment: Deployment,
        block: &Block,
        discovery: &mut SessionDiscovery,
    ) -> Result<Catalog> {
        let calls = ["MARKET_LIST", "GLV_LIST"]
            .into_iter()
            .map(|name| {
                call(
                    deployment.data_store,
                    DataStore::getAddressCountCall { key: key(name) },
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let counts = self
            .multicall(&calls, block)
            .await?
            .iter()
            .map(|r| {
                decode::<DataStore::getAddressCountCall>(r)?
                    .try_into()
                    .map_err(anyhow::Error::from)
            })
            .collect::<Result<Vec<usize>>>()?;
        ensure!(
            counts.iter().all(|&n| n <= MAX_CATALOG),
            "GMX catalog exceeds supported limit"
        );
        if let Some(catalog) = &discovery.gmx_catalog
            && catalog.markets.len() == counts[0]
            && catalog.glvs.len() == counts[1]
        {
            return Ok(catalog.clone());
        }
        let data_store = Address::from_str(deployment.data_store)?;
        let mut catalog = Catalog::default();
        // All page boundaries are known after the count read. Pack both
        // directories into the same Multicall stage instead of one RPC/page.
        let mut calls = Vec::new();
        let mut pages = Vec::new();
        for start in (0..counts[0]).step_by(PAGE_SIZE) {
            let end = (start + PAGE_SIZE).min(counts[0]);
            calls.push(call(
                deployment.reader,
                Reader::getMarketsCall {
                    dataStore: data_store,
                    start: U256::from(start),
                    end: U256::from(end),
                },
            )?);
            pages.push((false, end - start));
        }
        for start in (0..counts[1]).step_by(PAGE_SIZE) {
            let end = (start + PAGE_SIZE).min(counts[1]);
            calls.push(call(
                deployment.glv_reader,
                GlvReader::getGlvsCall {
                    dataStore: data_store,
                    start: U256::from(start),
                    end: U256::from(end),
                },
            )?);
            pages.push((true, end - start));
        }
        let results = self.multicall(&calls, block).await?;
        for ((is_glv, expected), result) in pages.into_iter().zip(results) {
            if is_glv {
                let glvs = decode::<GlvReader::getGlvsCall>(&result)?;
                ensure!(glvs.len() == expected, "Incomplete GMX GLV directory");
                catalog.glvs.extend(glvs);
            } else {
                let markets = decode::<Reader::getMarketsCall>(&result)?;
                ensure!(markets.len() == expected, "Incomplete GMX market directory");
                catalog.markets.extend(markets);
            }
        }
        let mut identities = BTreeSet::new();
        for market in &catalog.markets {
            ensure!(
                market.marketToken != Address::ZERO
                    && market.longToken != Address::ZERO
                    && market.shortToken != Address::ZERO,
                "Invalid GMX market identity"
            );
            ensure!(
                identities.insert(address(market.marketToken)),
                "Duplicate GMX receipt"
            );
        }
        for glv in &catalog.glvs {
            ensure!(
                glv.glvToken != Address::ZERO
                    && glv.longToken != Address::ZERO
                    && glv.shortToken != Address::ZERO,
                "Invalid GMX GLV identity"
            );
            ensure!(
                identities.insert(address(glv.glvToken)),
                "Duplicate GMX receipt"
            );
        }
        discovery.gmx_catalog = Some(catalog.clone());
        Ok(catalog)
    }
}
