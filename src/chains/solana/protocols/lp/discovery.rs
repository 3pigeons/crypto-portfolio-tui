use super::{
    Accounts, DiscoveredPosition, accounts::*, dependencies, raw_amount, required, token_info,
};
use crate::chains::solana::Solana;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct ReceiptInventory {
    pub keys: BTreeSet<String>,
    pub positions: Vec<DiscoveredPosition>,
    pub slot: u64,
    pub accounts: Accounts,
}

/// Shared token/mint/receipt probes are completed before protocol-specific work.
pub(crate) struct ReceiptProbes {
    pub accounts: Accounts,
    pub keys: BTreeSet<String>,
    pub slot: u64,
    candidates: BTreeMap<String, (Protocol, String, String, bool)>,
    pump_authorities: BTreeSet<String>,
    held_mints: BTreeSet<String>,
    fungible_jobs: Vec<(Protocol, String, usize)>,
}

impl Solana {
    /// These may be chunked: their contents discover dependencies only and never
    /// supply a displayed quantity. The final valuation round verifies one shared slot.
    pub(crate) async fn discover_read(
        &self,
        keys: &BTreeSet<String>,
        minimum_slot: u64,
    ) -> Result<(Accounts, u64)> {
        let keys: Vec<_> = keys.iter().cloned().collect();
        let replies: Vec<_> = crate::scheduling::unordered(4, keys.chunks(100).map(<[String]>::to_vec).map(|chunk| async move {
                let response = self.rpc("getMultipleAccounts", json!([chunk, {
                    "encoding":"jsonParsed", "commitment":self.config.commitment, "minContextSlot":minimum_slot
                }])).await?;
                let slot = response["context"]["slot"].as_u64().context("LP discovery missing context slot")?;
                ensure!(slot >= minimum_slot, "LP discovery slot regressed");
                let values = response["value"].as_array().context("Invalid LP account discovery response")?;
                ensure!(values.len() == chunk.len(), "Incomplete LP dependency discovery response");
                Ok::<_, anyhow::Error>((chunk.into_iter().zip(values.iter().cloned()).collect::<Accounts>(), slot))
            })).await;
        let mut accounts = BTreeMap::new();
        let mut slot = minimum_slot;
        for reply in replies {
            let (values, at) = reply?;
            accounts.extend(values);
            slot = slot.max(at);
        }
        Ok((accounts, slot))
    }

    pub(crate) async fn program_accounts(
        &self,
        program: &str,
        filters: Vec<Value>,
        minimum_slot: u64,
    ) -> Result<(Accounts, u64)> {
        let reply = self
            .rpc(
                "getProgramAccounts",
                json!([program, {
                    "encoding":"base64", "withContext":true, "commitment":self.config.commitment,
                    "minContextSlot":minimum_slot, "filters":filters
                }]),
            )
            .await
            .with_context(|| {
                format!("On-chain position discovery for {program}; RPC must support filtered getProgramAccounts")
            })?;
        let slot = reply["context"]["slot"]
            .as_u64()
            .context("LP program discovery missing context")?;
        ensure!(slot >= minimum_slot, "LP program discovery slot regressed");
        let mut accounts = Accounts::new();
        for entry in reply["value"]
            .as_array()
            .context("Invalid LP program discovery response")?
        {
            let key = entry["pubkey"]
                .as_str()
                .context("LP discovery missing pubkey")?;
            key_bytes(key)?;
            accounts.insert(key.into(), entry["account"].clone());
        }
        Ok((accounts, slot))
    }

    pub(crate) async fn discover_liquidity(&self, minimum_slot: u64) -> Result<ReceiptInventory> {
        let mut inventory = self.discover_receipt_inventory(minimum_slot).await?;
        for _ in 0..70 {
            for plan in &inventory.positions {
                inventory
                    .keys
                    .extend(dependencies(plan, &inventory.accounts)?);
            }
            let missing = inventory
                .keys
                .iter()
                .filter(|key| !inventory.accounts.contains_key(*key))
                .cloned()
                .collect::<BTreeSet<_>>();
            if missing.is_empty() {
                return Ok(inventory);
            }
            let (accounts, slot) = self.discover_read(&missing, inventory.slot).await?;
            inventory.accounts.extend(accounts);
            inventory.slot = inventory.slot.max(slot);
        }
        anyhow::bail!("LP dependencies did not converge after 70 discovery rounds")
    }

    /// One shared receipt-probe phase for liquidity and lending identities.
    /// Pools, positions, and markets are read later by the dependency resolver.
    pub(crate) async fn discover_receipt_inventory(
        &self,
        minimum_slot: u64,
    ) -> Result<ReceiptInventory> {
        let (probes, dlmm) = crate::scheduling::parallel(
            ("receipt probes", self.probe_receipt_inventory(minimum_slot)),
            (
                "Meteora positions",
                self.discover_dlmm_positions(minimum_slot),
            ),
        )
        .await?;
        let mut inventory = self.finish_receipt_inventory(probes).await?;
        inventory.positions.extend(dlmm.liquidity);
        inventory.accounts.extend(dlmm.accounts);
        inventory.slot = inventory.slot.max(dlmm.slot);
        Ok(inventory)
    }

    pub(crate) async fn probe_receipt_inventory(&self, minimum_slot: u64) -> Result<ReceiptProbes> {
        let (mut accounts, mut slot) = self.discover_token_inventory(minimum_slot).await?;
        let wallets: BTreeSet<_> = self
            .config
            .wallets
            .iter()
            .map(|w| w.address.as_str())
            .collect();
        // Zero balances are inventory hints only: omit dormant accounts to leave
        // room for pool state. A newly funded account is found on the next scan.
        let mut keys: BTreeSet<_> = wallets.iter().map(|s| (*s).to_owned()).collect();
        let mut held_mints = BTreeSet::new();
        let mut nft_mints = BTreeSet::new();
        for (key, account) in &accounts {
            let Some(info) = token_info(account) else {
                continue;
            };
            if !wallets.contains(
                info["owner"]
                    .as_str()
                    .context("Discovery token owner missing")?,
            ) || raw_amount(info)? == 0
            {
                continue;
            }
            let mint = info["mint"]
                .as_str()
                .context("Discovery token mint missing")?;
            key_bytes(mint)?;
            held_mints.insert(mint.to_owned());
            keys.insert(key.clone());
            if raw_amount(info)? == 1 && info["tokenAmount"]["decimals"].as_u64() == Some(0) {
                nft_mints.insert(mint.to_owned());
            }
        }
        let cfg = &self.config.liquidity;
        let pumpswap = cfg.enabled && cfg.pumpswap;
        let orca = cfg.enabled && cfg.orca;
        let meteora = cfg.enabled && cfg.meteora;
        let raydium = cfg.enabled && cfg.raydium;
        let mut mint_and_wallet_keys: BTreeSet<String> = held_mints
            .iter()
            .cloned()
            .chain(
                self.config
                    .wallets
                    .iter()
                    .map(|wallet| wallet.address.clone()),
            )
            .collect();
        // NFT position PDAs are derivable from the receipt mint without an indexer.
        let mut candidates = BTreeMap::new();
        let mut candidate_keys = BTreeSet::new();
        for mint in &nft_mints {
            let mint_bytes = key_bytes(mint)?;
            let mut families = Vec::new();
            if orca {
                families.extend([(Protocol::Orca, ORCA), (Protocol::Orca, ORCA_IMMUTABLE)]);
            }
            if raydium {
                families.push((Protocol::RayClmm, RAY_CLMM));
            }
            if meteora {
                families.push((Protocol::Damm, DAMM));
            }
            for (protocol, program) in families {
                let address = pda(program, &[b"position", &mint_bytes])?;
                candidate_keys.insert(address.clone());
                candidates.insert(address, (protocol, program.to_owned(), mint.clone(), false));
                if protocol == Protocol::Orca {
                    let address = pda(program, &[b"position_bundle", &mint_bytes])?;
                    candidate_keys.insert(address.clone());
                    candidates.insert(address, (protocol, program.to_owned(), mint.clone(), true));
                }
            }
        }
        mint_and_wallet_keys.extend(candidate_keys);
        if self.config.lending.juplend {
            for mint in &nft_mints {
                mint_and_wallet_keys.insert(
                    crate::chains::solana::protocols::lending::juplend::metadata_key(mint)?,
                );
            }
        }
        // Supported staking-pool identities are bundled/derivable from held
        // mints. Fetch their state in the same preliminary batch as the mint,
        // rather than adding a later resolver round. Clock is final-state only.
        if self.config.jupiter.nav_fallback {
            let plans = crate::chains::solana::nav::plans(&held_mints, &accounts, &wallets)?;
            mint_and_wallet_keys.extend(
                crate::chains::solana::nav::dependencies(&plans)
                    .into_iter()
                    .filter(|key| key != crate::chains::solana::protocols::lending::CLOCK),
            );
        }
        // Staking addresses are derivable without a discovery request. Read
        // them with mints/wallets rather than spending a dependency round later.
        if self.config.jup_staking {
            use crate::chains::solana::protocols::positions::jup_staking;
            mint_and_wallet_keys.insert(jup_staking::locker_key()?);
            mint_and_wallet_keys.insert(jup_staking::JUP_MINT.into());
            for wallet in &self.config.wallets {
                let escrow = jup_staking::escrow_key(&wallet.address)?;
                mint_and_wallet_keys.insert(jup_staking::vault_key(&escrow)?);
                mint_and_wallet_keys.insert(escrow);
            }
        }
        let (mint_accounts, at) = self.discover_read(&mint_and_wallet_keys, slot).await?;
        accounts.extend(mint_accounts);
        slot = slot.max(at);

        // Fungible LP mint authorities identify the relevant pool family, so we
        // don't run a program-wide scan for every ordinary wallet token.
        let ray_cp_authority = pda(RAY_CP, &[b"vault_and_lp_mint_auth_seed"])?;
        let ray_amm_authority = pda(RAY_AMM, &[b"amm authority"])?;
        let mut pump_authorities = BTreeSet::new();
        let mut fungible_jobs = Vec::new();
        for mint in &held_mints {
            let account = required(&accounts, mint)?;
            let authority = account["data"]["parsed"]["info"]["mintAuthority"].as_str();
            if let Some(authority) = authority {
                if pumpswap {
                    key_bytes(authority)?;
                    pump_authorities.insert(authority.to_owned());
                }
                if raydium && authority == ray_cp_authority {
                    fungible_jobs.push((Protocol::RayCp, mint.clone(), 136usize));
                }
                if raydium && authority == ray_amm_authority {
                    fungible_jobs.push((Protocol::RayAmm, mint.clone(), 464usize));
                }
            }
        }
        let probe_keys = pump_authorities
            .iter()
            .filter(|key| !accounts.contains_key(*key))
            .cloned()
            .collect();
        // Only mint-authority probes depend on the mint response. NFT and
        // lending metadata probes already joined the preceding account batch.
        let (receipt_accounts, at) = self.discover_read(&probe_keys, slot).await?;
        slot = slot.max(at);
        accounts.extend(receipt_accounts);
        Ok(ReceiptProbes {
            accounts,
            keys,
            slot,
            candidates,
            pump_authorities,
            held_mints,
            fungible_jobs,
        })
    }

    pub(crate) async fn finish_receipt_inventory(
        &self,
        probes: ReceiptProbes,
    ) -> Result<ReceiptInventory> {
        let ReceiptProbes {
            mut accounts,
            keys,
            mut slot,
            candidates,
            pump_authorities,
            held_mints,
            fungible_jobs,
        } = probes;
        let mut positions = Vec::new();
        if self.config.liquidity.enabled && self.config.liquidity.pumpswap {
            for (address, account) in &accounts {
                if !pump_authorities.contains(address) {
                    continue;
                }
                if account["owner"].as_str() != Some(PUMP) {
                    continue;
                }
                // Mint authorities are untrusted hints: anyone can assign a
                // fake mint's authority to an existing protocol/global account.
                if !Bytes::account(account, PUMP, None)?
                    .0
                    .starts_with(&discriminator("Pool"))
                {
                    continue;
                }
                let pool = Pool::parse(Protocol::PumpSwap, PUMP, account)?;
                if let PoolKind::Constant { receipt, .. } = pool.kind
                    && held_mints.contains(&receipt)
                {
                    positions.push(DiscoveredPosition {
                        protocol: Protocol::PumpSwap,
                        program: PUMP.into(),
                        address: address.clone(),
                        pool: address.clone(),
                        receipt: Some(receipt),
                        bundle: None,
                    });
                }
            }
        }
        let mut bundled = Vec::new();
        let mut bundled_keys = BTreeSet::new();
        for (address, account) in &accounts {
            if account.is_null() {
                continue;
            }
            let Some((protocol, program, mint, bundle)) = candidates.get(address) else {
                continue;
            };
            // Anyone can fund a derived PDA with SOL. A non-null account only
            // proves a position exists if the expected protocol owns it.
            if account["owner"].as_str() != Some(program) {
                continue;
            }
            if *bundle {
                let data = Bytes::account(account, program, Some("PositionBundle"))?;
                ensure!(data.key(8)? == *mint, "Orca bundle mint mismatch");
                for index in 0..=255u8 {
                    if data.u8(40 + usize::from(index) / 8)? & (1 << (index % 8)) == 0 {
                        continue;
                    }
                    let key = pda(
                        program,
                        &[
                            b"bundled_position",
                            &key_bytes(mint)?,
                            index.to_string().as_bytes(),
                        ],
                    )?;
                    bundled_keys.insert(key.clone());
                    bundled.push((key, program.clone(), mint.clone(), address.clone(), index));
                }
            } else {
                let state = PositionState::parse(*protocol, program, account)?;
                ensure!(state.receipt.as_ref() == Some(mint), "LP NFT mint mismatch");
                positions.push(DiscoveredPosition {
                    protocol: *protocol,
                    program: program.clone(),
                    address: address.clone(),
                    pool: state.pool,
                    receipt: Some(mint.clone()),
                    bundle: None,
                });
            }
        }
        let ((fungible, pools, pool_slot), (bundle_positions, bundle_slot)) =
            crate::scheduling::parallel(
                (
                    "fungible pools",
                    self.discover_fungible_pools(fungible_jobs, slot),
                ),
                (
                    "Orca bundle accounts",
                    self.discover_read(&bundled_keys, slot),
                ),
            )
            .await?;
        positions.extend(fungible);
        accounts.extend(pools);
        slot = slot.max(pool_slot).max(bundle_slot);
        for (address, program, receipt, bundle, index) in bundled {
            let position = PositionState::parse(
                Protocol::Orca,
                &program,
                required(&bundle_positions, &address)?,
            )?;
            ensure!(
                position.receipt.as_ref() == Some(&receipt),
                "Bundled position mint mismatch"
            );
            positions.push(DiscoveredPosition {
                protocol: Protocol::Orca,
                program,
                address,
                pool: position.pool,
                receipt: Some(receipt),
                bundle: Some((bundle, index)),
            });
        }
        accounts.extend(bundle_positions);

        Ok(ReceiptInventory {
            keys,
            positions,
            slot,
            accounts,
        })
    }
    async fn discover_fungible_pools(
        &self,
        fungible_jobs: Vec<(Protocol, String, usize)>,
        mut slot: u64,
    ) -> Result<(Vec<DiscoveredPosition>, Accounts, u64)> {
        let mut positions = Vec::new();
        let mut accounts = Accounts::new();
        let replies: Vec<_> = crate::scheduling::unordered(4, (fungible_jobs).into_iter().map(|(protocol, mint, offset)| async move {
            let mut filters = vec![json!({"memcmp":{"offset":offset,"bytes":mint}})];
            if protocol == Protocol::RayAmm { filters.push(json!({"dataSize":752})); }
            else { filters.push(json!({"memcmp":{"offset":0,"bytes":bs58::encode(discriminator("PoolState")).into_string()}})); }
            Ok::<_, anyhow::Error>((protocol, mint, self.program_accounts(protocol.program(), filters, slot).await?))
        })).await;
        for reply in replies {
            let (protocol, mint, (pools, at)) = reply?;
            slot = slot.max(at);
            ensure!(pools.len() <= 1, "LP mint maps to multiple Raydium pools");
            for (address, account) in &pools {
                let pool = Pool::parse(protocol, protocol.program(), account)?;
                ensure!(
                    matches!(pool.kind, PoolKind::Constant { receipt, .. } if receipt == mint),
                    "Discovered LP mint mismatch"
                );
                positions.push(DiscoveredPosition {
                    protocol,
                    program: protocol.program().into(),
                    address: address.clone(),
                    pool: address.clone(),
                    receipt: Some(mint.clone()),
                    bundle: None,
                });
            }
            // An authority match alone does not prove this is an LP mint.
            accounts.extend(pools);
        }

        Ok((positions, accounts, slot))
    }
}
