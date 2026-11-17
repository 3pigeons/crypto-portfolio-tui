//! Session identities only. Current catalog results never supply quantities.
use super::Kind;
use crate::chains::thru::{Thru, addresses, proto};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) type Registry = BTreeMap<Kind, BTreeSet<String>>;

impl Thru {
    pub(in crate::chains::thru) fn configured_protocol_identities(&self) -> Registry {
        let settings = &self.config.protocols;
        [
            (Kind::Clob, &settings.clob_markets),
            (Kind::Amm, &settings.amm_pools),
        ]
        .into_iter()
        .filter(|(kind, _)| kind.enabled(self))
        .map(|(kind, keys)| (kind, keys.iter().cloned().collect()))
        .collect()
    }
    pub(in crate::chains::thru) async fn protocol_identities(&self) -> Result<&Registry> {
        self.protocol_registry.get_or_try_init(|| async {
            let mut registry = self.configured_protocol_identities();
            if !self.config.protocols.discover_markets { return Ok(registry); }
            let mut count: usize = registry.values().map(BTreeSet::len).sum();
            for kind in Kind::ALL.into_iter().filter(|kind| kind.enabled(self)) {
                let keys = registry.entry(kind).or_default();
                let mut discovered = BTreeSet::new();
                let mut token = None;
                let mut cursors = BTreeSet::new();
                loop {
                    let response: proto::ListAccountsResponse = self.query("ListAccounts", proto::ListAccountsRequest {
                        view: 1,
                        version_context: Some(proto::CurrentVersion { current: Some(proto::Empty {}) }),
                        filter: Some(proto::Filter {
                            expression: Some(format!("account.meta.owner.value == params.owner_bytes && {} && !account.meta.flags.is_deleted", kind.catalog_filter())),
                            params: BTreeMap::from([("owner_bytes".into(), proto::FilterValue { bytes_value: Some(addresses::decode(kind.program())?.to_vec()) })]),
                        }),
                        page: Some(proto::PageRequest { page_size: Some(100), page_token: token }),
                    }).await.with_context(|| format!("{} program discovery", kind.name()))?;
                    ensure!(response.accounts.len() <= 100, "Thru protocol discovery page exceeds its limit");
                    for account in response.accounts {
                        let key: [u8; 32] = account.address.context("Missing protocol discovery address")?.value.try_into().map_err(|_| anyhow::anyhow!("Invalid protocol discovery address"))?;
                        let key = addresses::encode(&key);
                        ensure!(discovered.insert(key.clone()), "Duplicate Thru protocol discovery address");
                        count += usize::from(keys.insert(key));
                        ensure!(count <= self.config.protocols.max_accounts, "Thru protocol discovery exceeded max_accounts");
                    }
                    token = response.page.and_then(|page| page.next_page_token).filter(|token| !token.is_empty());
                    let Some(next) = &token else { break };
                    ensure!(next.len() <= 512 && cursors.insert(next.clone()) && cursors.len() <= self.config.protocols.max_accounts, "Invalid/repeated Thru protocol discovery cursor");
                }
            }
            Ok::<_, anyhow::Error>(registry)
        }).await
    }
}
