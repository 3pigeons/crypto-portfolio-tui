//! Wallet inventory, final-snapshot normalization and price application.
use super::{SOL_MINT, Solana, TOKEN_2022_PROGRAM, TOKEN_PROGRAM};
use crate::{
    chains::solana::jupiter::{Prices, Registry, trust},
    model::{Position, SourceSnapshot},
};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

impl Solana {
    /// Discovery returns addresses only. None of these responses supply displayed balances.
    pub async fn discover_accounts(&self, minimum_slot: u64) -> Result<(Vec<String>, u64)> {
        let mut keys: BTreeSet<String> = self
            .config
            .wallets
            .iter()
            .map(|w| w.address.clone())
            .collect();
        let jobs: Vec<_> = self
            .config
            .wallets
            .iter()
            .flat_map(|wallet| {
                [TOKEN_PROGRAM, TOKEN_2022_PROGRAM]
                    .map(|program| (wallet.address.clone(), program.to_owned()))
            })
            .collect();
        let responses: Vec<Result<Value>> = crate::scheduling::unordered(
            4,
            (jobs).into_iter().map(|(owner, program)| {
                let adapter = self.clone();
                async move {
                    adapter.rpc(
                    "getTokenAccountsByOwner",
                    json!([owner, {"programId":program}, {
                        "encoding":"base64", "dataSlice":{"offset":0,"length":0},
                        "commitment":adapter.config.commitment, "minContextSlot":minimum_slot
                    }]),
                )
                .await
                }
            }),
        )
        .await;
        let mut discovered_through = minimum_slot;
        for response in responses {
            let response = response?;
            let slot = response["context"]["slot"]
                .as_u64()
                .context("Discovery response missing context slot")?;
            ensure!(
                slot >= minimum_slot,
                "Discovery node returned an older slot than requested"
            );
            discovered_through = discovered_through.max(slot);
            for entry in response["value"]
                .as_array()
                .context("Invalid token account discovery response")?
            {
                let key = entry["pubkey"]
                    .as_str()
                    .context("Discovery missing token account address")?;
                ensure!(
                    crate::config::valid_address(key),
                    "Invalid discovered account address"
                );
                keys.insert(key.into());
            }
        }
        Ok((keys.into_iter().collect(), discovered_through))
    }

    /// Validated account reads for every wallet and discovered token account.
    pub async fn wallets(
        &self,
        minimum_slot: u64,
        registry: Option<&Registry>,
    ) -> Result<Vec<SourceSnapshot>> {
        let (keys, discovered_through) = self.discover_accounts(minimum_slot).await?;
        let result = self.account_snapshot(&keys, discovered_through).await?;
        self.parse_wallet_snapshot(&keys, &result, discovered_through, registry)
    }

    pub fn parse_wallet_snapshot(
        &self,
        keys: &[String],
        result: &Value,
        minimum_slot: u64,
        registry: Option<&Registry>,
    ) -> Result<Vec<SourceSnapshot>> {
        let observed = super::snapshot::Slots::parse(result)?;
        let slot = observed.last;
        ensure!(
            observed.first >= minimum_slot,
            "Snapshot node returned an older slot than discovery"
        );
        let accounts = result["value"]
            .as_array()
            .context("Invalid account snapshot response")?;
        ensure!(
            accounts.len() == keys.len(),
            "Incomplete account snapshot: requested {}, received {}",
            keys.len(),
            accounts.len()
        );
        let wallets: BTreeSet<_> = self
            .config
            .wallets
            .iter()
            .map(|w| w.address.as_str())
            .collect();
        let mut native: BTreeMap<&str, Decimal> = BTreeMap::new();
        let mut tokens: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
        for (key, account) in keys.iter().zip(accounts) {
            if wallets.contains(key.as_str()) {
                let lamports = if account.is_null() {
                    0
                } else {
                    account["lamports"]
                        .as_u64()
                        .context("Invalid native account balance")?
                };
                native.insert(key, Decimal::from_i128_with_scale(lamports.into(), 9));
            }
            if account.is_null() {
                continue;
            } // Closed/missing token accounts have no balance at S.
            if !account["owner"]
                .as_str()
                .is_some_and(|p| [TOKEN_PROGRAM, TOKEN_2022_PROGRAM].contains(&p))
            {
                continue;
            }
            // LP snapshots include underlying mint accounts as well as balances.
            // A mint (or multisig) is owned by the token program but is not a
            // wallet token account and has no token-account authority field.
            if account["data"]["parsed"]["type"]
                .as_str()
                .is_some_and(|kind| kind != "account")
            {
                continue;
            }
            let info = &account["data"]["parsed"]["info"];
            let owner = info["owner"]
                .as_str()
                .context("Token account snapshot is not jsonParsed")?;
            // Ownership may have changed since discovery. Use ownership in the snapshot.
            if wallets.contains(owner) {
                tokens
                    .entry(owner)
                    .or_default()
                    .push(json!({"pubkey":key,"account":account}));
            }
        }
        let registry_info = registry
            .map(|r| {
                format!(
                    "Jupiter registry loaded at startup {} ({} mints)",
                    r.loaded_at.strftime("%H:%M:%S UTC"),
                    r.tokens.len()
                )
            })
            .unwrap_or_else(|| "Jupiter startup registry unavailable".into());
        let now = Timestamp::now();
        self.config.wallets.iter().map(|wallet| {
            let sol = native.get(wallet.address.as_str()).context("Wallet missing from atomic account snapshot")?;
            let mut amounts = BTreeMap::from([(SOL_MINT.into(), *sol)]);
            let mut notices = Vec::new();
            if observed.shared().is_none() { notices.push(super::snapshot::COVERAGE_NOTICE.into()); }
            parse_token_accounts(&json!({"value":tokens.get(wallet.address.as_str()).cloned().unwrap_or_default()}), &mut amounts, &mut notices)?;
            let positions = amounts.into_iter().filter(|(_, amount)| *amount > Decimal::ZERO).map(|(mint, amount)| {
                let verification = trust(&mint, registry, &self.filter);
                let mut accounts = if mint == SOL_MINT { vec![wallet.address.clone()] } else { Vec::new() };
                accounts.extend(tokens.get(wallet.address.as_str()).into_iter().flatten().filter_map(|entry| {
                    (entry["account"]["data"]["parsed"]["info"]["mint"].as_str() == Some(mint.as_str()))
                        .then(|| entry["pubkey"].as_str().map(str::to_owned)).flatten()
                }));
                let name = if mint == SOL_MINT { "SOL".into() } else {
                    registry.and_then(|r| r.tokens.get(&mint)).map(|t| t.symbol.clone()).unwrap_or_else(|| "Unverified token".into())
                };
                Position { id:mint.clone(), name, mint:Some(mint.clone()), amount:Some(amount), reserved_amount:None, accounts, components:vec![], valuation_error:None, assets_usd:None, debt_usd:Some(Decimal::ZERO), net_usd:None,
                    price_usd:None, price_slot:None, price_source:None,
                    details:format!("Mint {mint} · {verification:?} · exact balance {}", amount.normalize()),
                    ignored:self.filter.ignore.contains(&mint), trust:Some(verification), ltv:None, liquidation_ltv:None }
            }).collect();
            Ok(SourceSnapshot { chain:"solana".into(), wallet:wallet.address.clone(), label:wallet.label.clone(), source:"Wallet".into(), cursor:slot, state_cursor:observed.shared(), fetched_at:now, positions, notices,
                freshness:format!("RPC {} · balances {} · inventory through slot {minimum_slot} · {registry_info}", self.config.commitment, observed.description()) })
        }).collect()
    }

    pub fn value_wallet(&self, source: &mut SourceSnapshot, prices: &Prices, current_slot: u64) {
        for position in &mut source.positions {
            if !position.accepted() {
                continue;
            }
            let mint = position.mint.as_ref().expect("wallet position has a mint");
            let quote = prices.get(mint);
            let fresh =
                quote.filter(|p| p.fresh(current_slot, self.config.jupiter.max_price_age_slots));
            let value =
                fresh.and_then(|p| position.amount.and_then(|amount| amount.checked_mul(p.usd)));
            position.assets_usd = value;
            position.net_usd = value;
            position.price_source = fresh.map(|p| {
                p.provenance
                    .clone()
                    .unwrap_or_else(|| "Jupiter Price V3".into())
            });
            position.price_usd = fresh.map(|p| p.usd);
            position.price_slot = quote.map(|p| p.block_id);
            let details = match quote {
                Some(p) if value.is_some() => format!(
                    "{} · $ {} · price slot {} · age {} slots",
                    position
                        .price_source
                        .as_deref()
                        .unwrap_or("Jupiter Price V3"),
                    p.usd.normalize(),
                    p.block_id,
                    current_slot.saturating_sub(p.block_id)
                ),
                Some(_) => "Jupiter price stale, invalid, or out of decimal range; excluded".into(),
                None => "No usable Jupiter price; unpriced".into(),
            };
            position.details.push_str(&format!("\n{details}"));
        }
    }
}

pub fn parse_token_accounts(
    data: &Value,
    amounts: &mut BTreeMap<String, Decimal>,
    notices: &mut Vec<String>,
) -> Result<()> {
    for entry in data["value"]
        .as_array()
        .context("Invalid token account response")?
    {
        let info = &entry["account"]["data"]["parsed"]["info"];
        let mint = info["mint"]
            .as_str()
            .context("Token account is not parsed; use a jsonParsed-capable RPC")?;
        let raw = info["tokenAmount"]["amount"]
            .as_str()
            .context("Missing token amount")?
            .parse::<u64>()
            .context("Invalid token amount")?;
        let decimals = info["tokenAmount"]["decimals"]
            .as_u64()
            .context("Missing token decimals")?;
        if decimals > 28 {
            if raw > 0 {
                notices.push(format!("Unsupported decimals for mint {mint}; excluded"));
            }
            continue;
        }
        // Integer units, never uiAmount (a float) or externally supplied metadata.
        let amount = Decimal::from_i128_with_scale(raw.into(), decimals as u32);
        let total = amounts.entry(mint.into()).or_default();
        *total = total.checked_add(amount).context("Token amount overflow")?;
        if let Some(extensions) = info["extensions"].as_array() {
            for extension in extensions {
                if extension["extension"]
                    .as_str()
                    .is_some_and(|name| name.to_lowercase().contains("confidentialtransfer"))
                {
                    notices.push(format!(
                        "Confidential balance for mint {mint} is not readable"
                    ));
                }
            }
        }
    }
    Ok(())
}
