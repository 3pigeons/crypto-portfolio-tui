//! Native Routescan inventory supplies NFT identities only. The shared reader
//! still validates the complete count and every owner at the canonical block.
use crate::chains::evm::Evm;
use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::BTreeSet, str::FromStr};

pub(super) fn is_routescan(base: &str, chain: u64) -> bool {
    reqwest::Url::parse(base).ok().is_some_and(|url| {
        url.path()
            .trim_end_matches('/')
            .ends_with(&format!("/v2/network/mainnet/evm/{chain}"))
    })
}

impl Evm {
    pub(super) async fn discover_routescan_v4_ids(
        &self,
        base: &str,
        wallet: &str,
        expected: usize,
    ) -> Result<Vec<U256>> {
        let mut endpoint = reqwest::Url::parse(base)?;
        endpoint.set_path(&format!(
            "{}/address/{wallet}/erc721-holdings",
            endpoint.path().trim_end_matches('/')
        ));
        let manager = Address::from_str(self.network.v4_manager())?;
        let chain = self.network.chain_id().to_string();
        let mut ids = BTreeSet::new();
        let mut cursor: Option<String> = None;
        let mut seen = BTreeSet::new();
        let queue = self
            .http
            .provider_policy(base, "routescan", Self::wallet_event_endpoint)?;
        for _ in 0..100 {
            let mut request = self
                .http
                .client
                .get(endpoint.clone())
                .query(&[("limit", "100")]);
            if let Some(cursor) = &cursor {
                request = request.query(&[("next", cursor)]);
            }
            // Share Routescan's existing queue across wallets and event/NFT
            // discovery. Every transport retry consumes the same paced budget.
            let policy = queue.request("v4_inventory", Some("events"));
            let page = self
                .http
                .json_with_policy(request, Some(&policy))
                .await
                .context("Routescan v4 NFT discovery")?;
            let items = page["items"]
                .as_array()
                .context("Invalid Routescan NFT page")?;
            ensure!(items.len() <= 100, "Oversized Routescan NFT page");
            for item in items {
                ensure!(
                    item["chainId"].as_str() == Some(chain.as_str()),
                    "Routescan NFT chain mismatch"
                );
                let contract = Address::from_str(
                    item["tokenAddress"]
                        .as_str()
                        .context("Missing Routescan NFT contract")?,
                )?;
                if contract != manager {
                    continue;
                }
                let id = U256::from_str(
                    item["tokenId"]
                        .as_str()
                        .context("Missing Routescan NFT ID")?,
                )?;
                ensure!(
                    id != U256::ZERO && ids.insert(id),
                    "Invalid/duplicate Routescan NFT ID"
                );
                ensure!(
                    ids.len() <= expected,
                    "Routescan NFT count exceeds canonical custody"
                );
            }
            // Exact cardinality plus subsequent same-block ownerOf checks prove
            // completeness, even if unrelated collections have more API pages.
            if ids.len() == expected {
                return Ok(ids.into_iter().collect());
            }
            let links = &page["link"];
            if links["next"].is_null() && links["nextToken"].is_null() {
                break;
            }
            ensure!(
                !items.is_empty(),
                "Empty Routescan NFT page has a continuation"
            );
            let next = links["nextToken"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 16384)
                .context("Missing/invalid Routescan NFT cursor")?;
            ensure!(
                seen.insert(next.to_owned()),
                "Repeated Routescan NFT cursor"
            );
            // Never follow a provider-supplied URL. Only its opaque cursor is
            // sent back to the configured endpoint.
            cursor = Some(next.into());
        }
        bail!("Routescan could not discover all {expected} current v4 NFTs within 100 pages")
    }
}
