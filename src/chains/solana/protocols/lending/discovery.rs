//! Discover lending identities; quantities are reread at the final slot.
use crate::chains::solana::{
    Solana,
    protocols::lp::{
        Accounts,
        accounts::{discriminator, pda},
        raw_amount, token_info,
    },
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

use super::{LendingPlan, juplend};
impl Solana {
    pub(crate) async fn discover_lending(
        &self,
        accounts: &mut Accounts,
        minimum_slot: &mut u64,
    ) -> Result<Vec<LendingPlan>> {
        let mut held = BTreeMap::<String, bool>::new();
        let wallets = self
            .config
            .wallets
            .iter()
            .map(|w| w.address.as_str())
            .collect::<BTreeSet<_>>();
        for account in accounts.values() {
            let Some(info) = token_info(account) else {
                continue;
            };
            if !info["owner"]
                .as_str()
                .is_some_and(|owner| wallets.contains(owner))
                || raw_amount(info)? == 0
            {
                continue;
            }
            let mint = info["mint"]
                .as_str()
                .context("Lending inventory mint missing")?;
            held.entry(mint.into())
                .and_modify(|nft| {
                    *nft |= raw_amount(info).is_ok_and(|v| v == 1)
                        && info["tokenAmount"]["decimals"].as_u64() == Some(0)
                })
                .or_insert(
                    raw_amount(info)? == 1 && info["tokenAmount"]["decimals"].as_u64() == Some(0),
                );
        }
        let mut jobs: Vec<(String, String, usize, String)> = Vec::new();
        let mut earn_receipts = BTreeSet::new();
        if self.config.lending.juplend {
            // The shared receipt probe already fetched NFT metadata alongside
            // LP position PDAs. Reuse those hints instead of issuing another read.
            let admin = pda(juplend::EARN, &[b"lending_admin"])?;
            for (mint, nft) in held {
                if accounts.get(&mint).is_some_and(|a| {
                    a["data"]["parsed"]["info"]["mintAuthority"].as_str() == Some(&admin)
                }) {
                    earn_receipts.insert(mint.clone());
                }
                // Batch metadata reads avoid a program scan for every unrelated
                // NFT. Ignore names/symbols; verify any hint against Position.
                if nft
                    && accounts
                        .get(&juplend::metadata_key(&mint)?)
                        .is_some_and(|a| juplend::borrow_metadata_hint(a, &mint).unwrap_or(false))
                {
                    jobs.push((juplend::BORROW.to_owned(), "Position".into(), 14usize, mint));
                }
            }
        }
        let (earn_markets, at) = self.earn_addresses(&earn_receipts, *minimum_slot).await?;
        *minimum_slot = (*minimum_slot).max(at);
        let slot = *minimum_slot;
        let replies = crate::scheduling::unordered(
            4,
            (jobs)
                .into_iter()
                .map(|(program, name, offset, key)| async move {
                    let filters = vec![
                        json!({"memcmp": {
                            "offset": 0,
                            "bytes": bs58::encode(discriminator(&name)).into_string(),
                        }}),
                        json!({"memcmp": {"offset": offset, "bytes": key}}),
                    ];
                    let data = self.program_accounts(&program, filters, slot).await?;
                    Ok::<_, anyhow::Error>((program, key, data))
                }),
        )
        .await;
        let mut plans = earn_markets
            .into_iter()
            .map(|(address, receipt)| LendingPlan::JupEarn { address, receipt })
            .collect::<Vec<_>>();
        let mut seen = plans
            .iter()
            .map(|p| p.address().to_owned())
            .collect::<BTreeSet<_>>();
        for reply in replies {
            let (program, key, (values, slot)) = reply?;
            *minimum_slot = (*minimum_slot).max(slot);
            for address in values.keys() {
                ensure!(
                    seen.insert(address.clone()),
                    "Duplicate lending position in discovery"
                );
                plans.push(if program == juplend::BORROW {
                    LendingPlan::JupBorrow {
                        address: address.clone(),
                        receipt: key.clone(),
                    }
                } else {
                    LendingPlan::Project0 {
                        address: address.clone(),
                    }
                });
            }
            accounts.extend(values);
        }
        Ok(plans)
    }
}
