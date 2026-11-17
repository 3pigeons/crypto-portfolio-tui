//! Once-per-session chain identity and mint-address discovery. The registry
//! holds no balances, mint decimals, symbols, prices or mutable quantities.
use super::{Thru, addresses, proto};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Registry {
    pub mints: BTreeSet<String>,
    pub notices: Vec<String>,
}
impl Thru {
    pub(super) async fn ensure_network(&self) -> Result<()> {
        self.network
            .get_or_try_init(|| async {
                let chain: proto::ChainInfo = self.query("GetChainInfo", proto::Empty {}).await?;
                ensure!(
                    chain.chain_id == 2,
                    "Thru endpoint must be betanet (chain ID 2), received {}",
                    chain.chain_id
                );
                Ok::<_, anyhow::Error>(())
            })
            .await?;
        Ok(())
    }
    pub(super) async fn token_registry(&self) -> &Registry {
        self.registry.get_or_init(||async {
            let mut mints=BTreeSet::from([addresses::WTHRU_MINT.to_owned()]);
            mints.extend(self.config.tokens.extra.iter().cloned());
            for value in self.filter.include.iter().chain(&self.filter.allow) {
                if addresses::decode(value).is_ok(){mints.insert(value.clone());}
            }
            let mut notices=Vec::new();
            if self.config.tokens.discover_mints {
                match self.discover_mint_identities().await {
                    Ok(found) if found.is_empty()=>notices.push("Betanet mint discovery returned no identities; checking WTHRU, configured mints and explicit token accounts only".into()),
                    Ok(found)=>mints.extend(found),
                    Err(error)=>notices.push(format!("Betanet startup mint discovery failed: {error:#}; checking bundled/configured identities")),
                }
            }
            if mints.len()>self.config.tokens.max_mints {
                // Preserve explicit identities and make the failed automatic
                // discovery visible instead of silently dropping a subset.
                mints=BTreeSet::from([addresses::WTHRU_MINT.to_owned()]);
                mints.extend(self.config.tokens.extra.iter().cloned());
                mints.extend(self.filter.include.iter().chain(&self.filter.allow).filter(|a|addresses::decode(a).is_ok()).cloned());
                notices.push("Betanet combined mint inventory exceeded max_mints; automatic identities excluded".into());
            }
            Registry{mints,notices}
        }).await
    }
    async fn discover_mint_identities(&self) -> Result<BTreeSet<String>> {
        let mut mints = BTreeSet::new();
        let mut page_token = None;
        let mut pages = BTreeSet::new();
        loop {
            let response:proto::ListAccountsResponse=self.query("ListAccounts",proto::ListAccountsRequest{
                view:1,
                version_context:Some(proto::CurrentVersion{current:Some(proto::Empty{})}),
                filter:Some(proto::Filter{
                    expression:Some(format!("account.meta.owner.value == params.owner_bytes && account.meta.data_size == uint({}) && !account.meta.flags.is_deleted", super::accounts::MINT_ACCOUNT_SIZE)),
                    params:BTreeMap::from([("owner_bytes".into(),proto::FilterValue{bytes_value:Some(addresses::decode(addresses::TOKEN_PROGRAM)?.to_vec())})]),
                }),
                page:Some(proto::PageRequest{page_size:Some(500),page_token:page_token.clone()}),
            }).await?;
            ensure!(
                response.accounts.len() <= 500,
                "Thru mint page exceeds requested size"
            );
            for account in response.accounts {
                let key = account
                    .address
                    .context("Missing Thru mint discovery address")?;
                let key: [u8; 32] = key
                    .value
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid Thru mint discovery public key"))?;
                ensure!(
                    mints.insert(addresses::encode(&key)),
                    "Duplicate Thru mint discovery identity"
                );
                ensure!(
                    mints.len() <= self.config.tokens.max_mints,
                    "Thru mint discovery exceeded max_mints"
                );
            }
            page_token = response
                .page
                .and_then(|p| p.next_page_token)
                .filter(|t| !t.is_empty());
            let Some(token) = &page_token else { break };
            ensure!(
                token.len() <= 512
                    && pages.insert(token.clone())
                    && pages.len() <= self.config.tokens.max_mints,
                "Invalid/repeated Thru mint discovery cursor"
            );
        }
        Ok(mints)
    }
}
