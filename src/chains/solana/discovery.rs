//! Recurring inventory discovery. Quantities here are hints only; every
//! published quantity is reread from the final account reads.
mod owners;

use super::{SOL_MINT, Solana};
use crate::chains::solana::{
    jupiter::{Registry, trust},
    nav,
    protocols::{
        lending::{self, LendingPlan, juplend, project0},
        lp::{Accounts, DiscoveredPosition, raw_amount, token_info},
        positions::{self, Plan, save},
    },
};
use crate::scheduling;
use anyhow::{Context, Result, ensure};
use num_bigint::BigUint;
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeSet;

#[derive(Default)]
pub(crate) struct RefreshInventory {
    pub keys: Vec<String>,
    pub minimum_slot: u64,
    pub liquidity: Vec<DiscoveredPosition>,
    pub lending: Vec<LendingPlan>,
    pub positions: Vec<Plan>,
    pub nav: Vec<nav::Plan>,
    pub accounts: Accounts,
}
impl Solana {
    /// Reuse parsed token-account discovery instead of fetching all token
    /// accounts again. Only addresses/mint identities are retained for the final
    /// read. An unparsed response falls back to a bounded discovery account read.
    pub(crate) async fn discover_token_inventory(
        &self,
        minimum_slot: u64,
    ) -> Result<(Accounts, u64)> {
        let jobs = self
            .config
            .wallets
            .iter()
            .flat_map(|wallet| {
                [super::TOKEN_PROGRAM, super::TOKEN_2022_PROGRAM]
                    .map(|program| (wallet.address.clone(), program.to_owned()))
            })
            .collect::<Vec<_>>();
        let replies = crate::scheduling::unordered(
            4,
            (jobs).into_iter().map(|(owner, program)| async move {
                let options = json!({
                    "encoding": "jsonParsed",
                    "commitment": self.config.commitment,
                    "minContextSlot": minimum_slot,
                });
                self.rpc(
                    "getTokenAccountsByOwner",
                    json!([owner, {"programId": program}, options]),
                )
                .await
            }),
        )
        .await;
        let mut accounts = Accounts::new();
        let mut missing = BTreeSet::new();
        let mut slot = minimum_slot;
        for reply in replies {
            let reply = reply?;
            let at = reply["context"]["slot"]
                .as_u64()
                .context("Token discovery slot missing")?;
            ensure!(at >= minimum_slot, "Token discovery slot regressed");
            slot = slot.max(at);
            for entry in reply["value"]
                .as_array()
                .context("Invalid token discovery response")?
            {
                let key = entry["pubkey"]
                    .as_str()
                    .context("Token discovery address missing")?;
                crate::chains::solana::protocols::lp::accounts::key_bytes(key)?;
                if token_info(&entry["account"]).is_some() {
                    accounts.insert(key.into(), entry["account"].clone());
                } else {
                    missing.insert(key.into());
                }
            }
        }
        let (remaining, at) = self.discover_read(&missing, slot).await?;
        accounts.extend(remaining);
        Ok((accounts, slot.max(at)))
    }

    pub(crate) async fn discover_refresh_inventory(
        &self,
        minimum_slot: u64,
    ) -> Result<RefreshInventory> {
        let needs_protocols = self.config.jupiter.nav_fallback
            || self.config.native_stake
            || self.config.jup_staking
            || self.config.lending.juplend
            || self.config.lending.project0
            || self.config.lending.save
            || (self.config.liquidity.enabled && self.config.liquidity.kamino);
        if !needs_protocols && !self.config.liquidity.enabled {
            let (keys, minimum_slot) = self.discover_accounts(minimum_slot).await?;
            return Ok(RefreshInventory {
                keys,
                minimum_slot,
                ..Default::default()
            });
        }
        // Authority scans do not need token receipts. They share the scan
        // queue while token/mint/account probes use the independent RPC permits.
        let (mut probes, owners) = scheduling::parallel(
            ("receipt probes", self.probe_receipt_inventory(minimum_slot)),
            (
                "owner positions",
                self.discover_owner_positions(minimum_slot),
            ),
        )
        .await?;
        probes.slot = probes.slot.max(owners.slot);
        probes.accounts.extend(owners.accounts);
        let mut lending_accounts = probes.accounts.clone();
        let mut other_accounts = probes.accounts.clone();
        let mut lending_slot = probes.slot;
        let mut other_slot = probes.slot;
        // Receipt metadata is now available: lending/strategy work need not
        // wait for Raydium pool scans or occupied Orca bundle reads.
        let (receipts, lending, positions) = scheduling::parallel3(
            ("liquidity receipts", self.finish_receipt_inventory(probes)),
            (
                "lending positions",
                self.discover_lending(&mut lending_accounts, &mut lending_slot),
            ),
            (
                "receipt positions",
                self.discover_receipt_positions(
                    &mut other_accounts,
                    &mut other_slot,
                    &owners.farm_users,
                ),
            ),
        )
        .await?;
        let mut inventory = RefreshInventory {
            keys: receipts.keys.into_iter().collect(),
            minimum_slot: receipts.slot.max(lending_slot).max(other_slot),
            liquidity: receipts.positions,
            accounts: receipts.accounts,
            lending,
            positions,
            ..Default::default()
        };
        inventory.liquidity.extend(owners.liquidity);
        inventory.lending.extend(owners.lending);
        inventory.positions.extend(owners.positions);
        // Only merge newly fetched hints; an unchanged branch copy must not
        // overwrite another branch's later discovery reads.
        lending_accounts.retain(|key, _| !inventory.accounts.contains_key(key));
        other_accounts.retain(|key, _| !inventory.accounts.contains_key(key));
        inventory.accounts.extend(lending_accounts);
        inventory.accounts.extend(other_accounts);
        self.resolve_refresh_dependencies(&mut inventory).await?;
        Ok(inventory)
    }

    async fn resolve_refresh_dependencies(&self, inventory: &mut RefreshInventory) -> Result<()> {
        let wallets = self
            .config
            .wallets
            .iter()
            .map(|w| w.address.as_str())
            .collect();
        let mut keys = inventory.keys.iter().cloned().collect::<BTreeSet<_>>();
        for _ in 0..70 {
            let mut needed = BTreeSet::new();
            for plan in &inventory.liquidity {
                needed.extend(crate::chains::solana::protocols::lp::dependencies(
                    plan,
                    &inventory.accounts,
                )?);
            }
            for plan in &inventory.lending {
                needed.extend(lending::dependencies(plan, &inventory.accounts)?);
            }
            for plan in &inventory.positions {
                needed.extend(positions::dependencies(plan, &inventory.accounts)?);
            }
            if self.config.jupiter.nav_fallback {
                let candidates = keys.union(&needed).cloned().collect();
                inventory.nav = nav::plans(&candidates, &inventory.accounts, &wallets)?;
                needed.extend(nav::dependencies(&inventory.nav));
            }
            keys.extend(needed.iter().cloned());
            let missing = needed
                .into_iter()
                .filter(|key| {
                    key.as_str() != lending::CLOCK && !inventory.accounts.contains_key(key)
                })
                .collect::<BTreeSet<_>>();
            if missing.is_empty() {
                inventory.keys = keys.into_iter().collect();
                return Ok(());
            }
            let (accounts, slot) = self.discover_read(&missing, inventory.minimum_slot).await?;
            inventory.minimum_slot = inventory.minimum_slot.max(slot);
            inventory.accounts.extend(accounts);
        }
        anyhow::bail!("Protocol dependencies did not converge after 70 discovery rounds")
    }
}
impl RefreshInventory {
    fn receipts(&self) -> BTreeSet<&String> {
        self.liquidity
            .iter()
            .filter_map(|p| p.receipt.as_ref())
            .chain(self.lending.iter().filter_map(LendingPlan::receipt))
            .chain(self.positions.iter().filter_map(Plan::receipt))
            .collect()
    }

    /// Price identities can be discovered before the balance snapshot. Do not
    /// price spam or known receipt tokens that will be unwrapped into a claim.
    pub fn anticipated_price_mints(
        &self,
        adapter: &Solana,
        registry: Option<&Registry>,
    ) -> Result<BTreeSet<String>> {
        let receipts = self.receipts();
        let wallets = adapter
            .config
            .wallets
            .iter()
            .map(|w| w.address.as_str())
            .collect::<BTreeSet<_>>();
        let mut mints = BTreeSet::new();
        for key in &self.keys {
            let Some(account) = self.accounts.get(key) else {
                continue;
            };
            let is_underlying = account["data"]["parsed"]["type"] == "mint";
            let candidate = if is_underlying {
                Some(key.as_str())
            } else if let Some(info) = token_info(account)
                && info["owner"].as_str().is_some_and(|w| wallets.contains(w))
                && raw_amount(info)? > 0
            {
                info["mint"].as_str()
            } else {
                None
            };
            if let Some(mint) = candidate
                && !receipts.iter().any(|receipt| receipt.as_str() == mint)
                && trust(mint, registry, &adapter.filter).accepted()
                && (is_underlying || !adapter.filter.ignore.iter().any(|ignored| ignored == mint))
            {
                mints.insert(mint.into());
            }
        }
        // Pool state identifies both mints even when an underlying mint account
        // has not been needed in preliminary reads (for example LP-only mode).
        for plan in &self.liquidity {
            let pool = crate::chains::solana::protocols::lp::accounts::Pool::parse(
                plan.protocol,
                &plan.program,
                crate::chains::solana::protocols::lp::required(&self.accounts, &plan.pool)?,
            )?;
            for mint in pool.mints {
                if trust(&mint, registry, &adapter.filter).accepted() {
                    mints.insert(mint);
                }
            }
        }
        if !self.nav.is_empty()
            || adapter.config.wallets.iter().any(|w| {
                self.accounts
                    .get(&w.address)
                    .is_some_and(|a| a["lamports"].as_u64().unwrap_or(0) > 0)
            })
            || self
                .positions
                .iter()
                .any(|p| matches!(p, Plan::Stake { .. }))
        {
            mints.insert(SOL_MINT.into());
        }
        // Liability mints must be priced even outside the verified registry.
        // They come from validated protocol state, never arbitrary wallet spam.
        for plan in &self.lending {
            match plan {
                LendingPlan::JupBorrow { address, .. } => {
                    let position = juplend::BorrowState::read(&self.accounts, address)?;
                    let config = crate::chains::solana::protocols::lp::accounts::Bytes::account(
                        crate::chains::solana::protocols::lp::required(
                            &self.accounts,
                            &position.config_key()?,
                        )?,
                        juplend::BORROW,
                        Some("VaultConfig"),
                    )?;
                    mints.insert(config.key(186)?);
                }
                LendingPlan::Project0 { address } => {
                    let margin = project0::MarginAccount::read(&self.accounts, address)?;
                    for balance in &margin.balances {
                        if balance.liabilities > BigUint::from(0u8) {
                            mints.insert(project0::Bank::read(&self.accounts, &balance.bank)?.mint);
                        }
                    }
                }
                _ => {}
            }
        }
        for plan in &self.positions {
            if let Plan::SaveObligation { address } = plan {
                for (reserve, ..) in save::Obligation::read(&self.accounts, address)?.borrows {
                    mints.insert(save::bytes(&self.accounts, &reserve, 619)?.key(42)?);
                }
            }
        }
        Ok(mints)
    }

    pub fn parse_snapshot(
        &self,
        adapter: &Solana,
        result: &Value,
        registry: Option<&Registry>,
    ) -> Result<nav::OnchainRead> {
        let mut sources = adapter.parse_liquidity_snapshot(
            &self.keys,
            result,
            self.minimum_slot,
            &self.liquidity,
            registry,
        )?;
        let receipts = self.receipts();
        for source in &mut sources {
            if source.source == "Wallet" {
                source
                    .positions
                    .retain(|p| p.mint.as_ref().is_none_or(|mint| !receipts.contains(mint)));
            }
        }
        sources.extend(adapter.parse_lending_snapshot(
            &self.keys,
            result,
            self.minimum_slot,
            &self.lending,
            registry,
        )?);
        sources.extend(adapter.parse_positions_snapshot(
            &self.keys,
            result,
            self.minimum_slot,
            &self.positions,
            registry,
        )?);
        let observed = super::snapshot::Slots::parse(result)?;
        let values = result["value"]
            .as_array()
            .context("Snapshot accounts missing")?;
        ensure!(
            values.len() == self.keys.len(),
            "Snapshot inventory incomplete"
        );
        let accounts = self
            .keys
            .iter()
            .cloned()
            .zip(values.iter().cloned())
            .collect();
        let (rates, errors) = nav::read(&self.nav, &accounts, observed);
        Ok(nav::OnchainRead {
            sources,
            rates,
            errors,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chains::solana::protocols::{
            lending::CLOCK,
            lp::accounts::{PUMP, Protocol, discriminator, key_bytes, pda},
            positions::kamino_liquidity,
        },
        config::Config,
    };
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::sync::{Arc, Mutex};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};
    fn key(n: u8) -> String {
        bs58::encode([n; 32]).into_string()
    }
    fn data(name: &str, length: usize, keys: &[(usize, String)]) -> Vec<u8> {
        let mut bytes = vec![0; length];
        bytes[..8].copy_from_slice(&discriminator(name));
        for (offset, key) in keys {
            bytes[*offset..*offset + 32].copy_from_slice(&key_bytes(key).unwrap());
        }
        bytes
    }
    fn account(program: &str, data: Vec<u8>) -> Value {
        json!({"owner":program,"data":[STANDARD.encode(data),"base64"]})
    }
    #[tokio::test]
    async fn lp_earn_save_and_strategy_roots_share_one_batch_and_common_mints_are_read_once() {
        let server = MockServer::start().await;
        let receipt = pda(
            juplend::EARN,
            &[b"f_token_mint", &key_bytes(&key(1)).unwrap()],
        )
        .unwrap();
        let earn = pda(
            juplend::EARN,
            &[
                b"lending",
                &key_bytes(&key(1)).unwrap(),
                &key_bytes(&receipt).unwrap(),
            ],
        )
        .unwrap();
        let reserve = juplend::reserve_key(&key(1)).unwrap();
        let mut save_data = vec![0; 619];
        save_data[0] = 1;
        save_data[42..74].copy_from_slice(&key_bytes(&key(1)).unwrap());
        save_data[227..259].copy_from_slice(&key_bytes(&key(42)).unwrap());
        let roots = Accounts::from([
            (
                key(11),
                account(
                    PUMP,
                    data(
                        "Pool",
                        211,
                        &[
                            (43, key(1)),
                            (75, key(2)),
                            (107, key(12)),
                            (139, key(70)),
                            (171, key(71)),
                        ],
                    ),
                ),
            ),
            (
                earn.clone(),
                account(
                    juplend::EARN,
                    data(
                        "Lending",
                        196,
                        &[
                            (8, key(1)),
                            (40, receipt.clone()),
                            (75, key(80)),
                            (131, reserve),
                        ],
                    ),
                ),
            ),
            (
                key(31),
                account(
                    kamino_liquidity::PROGRAM,
                    data(
                        "WhirlpoolStrategy",
                        4096,
                        &[
                            (40, key(74)),
                            (400, key(72)),
                            (432, key(73)),
                            (544, key(1)),
                            (576, key(2)),
                            (720, key(32)),
                        ],
                    ),
                ),
            ),
            (key(41), account(save::PROGRAM, save_data)),
        ]);
        let groups = Arc::new(Mutex::new(Vec::<BTreeSet<String>>::new()));
        let observed = groups.clone();
        Mock::given(method("POST")).respond_with(move |request:&Request| {
            let body:Value=request.body_json().unwrap();
            assert_eq!(body["method"],"getMultipleAccounts");
            let keys=body["params"][0].as_array().unwrap();
            let set=keys.iter().map(|k|k.as_str().unwrap().to_owned()).collect::<BTreeSet<_>>();
            assert_eq!(set.len(),keys.len());assert!(keys.len()<=100);
            observed.lock().unwrap().push(set);
            let values=keys.iter().map(|k|roots.get(k.as_str().unwrap()).cloned().unwrap_or(Value::Null)).collect::<Vec<_>>();
            ResponseTemplate::new(200).set_body_json(json!({"result":{
                "context":{"slot":body["params"][1]["minContextSlot"].as_u64().unwrap()+1},"value":values
            }}))
        }).expect(2).mount(&server).await;
        let config: Config = toml::from_str(&format!(
            r#"[[wallets]]
label="Test"
address="{1}"
chains = ["solana"]


[chains.solana]
rpc_url="{0}"
refresh_every_slots=20
[chains.solana.jupiter]
nav_fallback=false
"#,
            server.uri(),
            key(90)
        ))
        .unwrap();
        let adapter = Solana::new(
            config.chains["solana"].as_solana().unwrap().clone(),
            config.tokens,
        )
        .unwrap();
        let mut inventory = RefreshInventory {
            minimum_slot: 100,
            liquidity: vec![DiscoveredPosition {
                protocol: Protocol::PumpSwap,
                program: PUMP.into(),
                address: key(11),
                pool: key(11),
                receipt: Some(key(12)),
                bundle: None,
            }],
            lending: vec![LendingPlan::JupEarn {
                address: earn.clone(),
                receipt,
            }],
            positions: vec![
                Plan::KaminoLiquidity {
                    address: key(31),
                    receipt: key(32),
                    users: Vec::new(),
                },
                Plan::SaveReceipt {
                    address: key(41),
                    receipt: key(42),
                },
            ],
            ..Default::default()
        };
        adapter
            .resolve_refresh_dependencies(&mut inventory)
            .await
            .unwrap();
        let groups = groups.lock().unwrap();
        assert_eq!(groups.len(), 2);
        assert!(groups[0].is_superset(&BTreeSet::from([key(11), earn, key(31), key(41)])));
        assert!(groups[1].contains(&key(1)) && groups[1].contains(&key(2)));
        assert!(!groups[0].contains(&key(1))); // Unknown until the root accounts were read.
        assert!(inventory.keys.contains(&CLOCK.to_owned()));
        assert_eq!(inventory.minimum_slot, 102);
    }
}
