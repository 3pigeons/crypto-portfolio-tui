//! Canonical AMM LP receipts. Receipt quantities are exact; reserve balances
//! describe the pool and are not asserted to be the wallet's redeemable share.
use super::{Collected, Draft, Kind, layout::*};
use crate::chains::thru::{Thru, accounts::Account, addresses};
use anyhow::{Context, Result, ensure};
use num_bigint::BigInt;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Pool {
    address: String,
    authority: String,
    mint_one: String,
    mint_two: String,
    vault_one: String,
    vault_two: String,
    lp: String,
    locked: u64,
    wallets: Vec<(String, String)>,
}
impl Pool {
    pub fn parse(address: &str, data: &[u8], thru: &Thru) -> Result<Self> {
        // Current AmmProgramAccount wraps the existing metadata in a pool-v1 tag.
        // Keep accepting the bare metadata used by earlier deployments.
        let data = match data {
            [1, metadata @ ..] if metadata.len() == 203 => metadata,
            _ => data,
        };
        ensure!(
            data.len() == 203 && data[0] == 1,
            "Unsupported/uninitialized Thru AMM pool"
        );
        let fee = u16::from_le_bytes(bytes(data, 9)?);
        let one = bytes::<32>(data, 43)?;
        let two = bytes::<32>(data, 75)?;
        ensure!(
            one < two && (1..=500).contains(&fee),
            "Invalid Thru AMM mint ordering/fee"
        );
        let seed = Sha256::new()
            .chain_update(one)
            .chain_update(two)
            .chain_update(fee.to_le_bytes())
            .finalize()
            .into();
        ensure!(
            addresses::program_address(&addresses::decode(addresses::AMM_PROGRAM)?, &seed)
                == addresses::decode(address)?,
            "Thru AMM pool derivation mismatch"
        );
        let lp = key(data, 171)?;
        let wallets = thru
            .config
            .wallets
            .iter()
            .map(|wallet| {
                Ok((
                    wallet.address.clone(),
                    addresses::encode(&addresses::token_account(
                        &addresses::decode(&wallet.address)?,
                        &addresses::decode(&lp)?,
                    )),
                ))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            address: address.into(),
            authority: key(data, 11)?,
            mint_one: addresses::encode(&one),
            mint_two: addresses::encode(&two),
            vault_one: key(data, 107)?,
            vault_two: key(data, 139)?,
            lp,
            locked: u64_at(data, 1)?,
            wallets,
        })
    }
    pub fn dependencies(&self, out: &mut BTreeSet<String>) {
        out.extend([
            self.lp.clone(),
            self.vault_one.clone(),
            self.vault_two.clone(),
        ]);
        out.extend(self.wallets.iter().map(|(_, account)| account.clone()));
    }
    pub fn collect(
        self,
        thru: &Thru,
        accounts: &BTreeMap<String, Account>,
        out: &mut Collected,
    ) -> Result<()> {
        let lp = accounts.get(&self.lp).context("Missing Thru AMM LP mint")?;
        let _ = lp.mint()?;
        ensure!(
            key(&lp.data, 42)? == self.authority,
            "Thru AMM LP mint authority mismatch"
        );
        let one = vault(accounts, &self.vault_one, &self.authority)?;
        let two = vault(accounts, &self.vault_two, &self.authority)?;
        ensure!(
            addresses::encode(&one.mint) == self.mint_one
                && addresses::encode(&two.mint) == self.mint_two,
            "Thru AMM vault mint mismatch"
        );
        ensure!(
            self.lp != self.mint_one
                && self.lp != self.mint_two
                && self.vault_one != self.vault_two,
            "Invalid Thru AMM receipt/vault identity"
        );
        ensure!(
            out.receipts.insert(self.lp.clone()),
            "Thru AMM pools share an LP receipt identity"
        );
        let mut candidates: BTreeSet<_> = self
            .wallets
            .iter()
            .map(|(_, account)| account.clone())
            .collect();
        candidates.extend(thru.config.tokens.accounts.iter().cloned());
        let mut balances = BTreeMap::<String, (BigInt, Vec<String>)>::new();
        for key in candidates {
            let Some(account) = accounts.get(&key).filter(|account| !account.deleted()) else {
                continue;
            };
            let token = account.token()?;
            if token.amount == 0 && token.owner == [0; 32] && token.mint == [0; 32] {
                continue;
            }
            let owner = addresses::encode(&token.owner);
            if let Some((expected, _)) = self.wallets.iter().find(|(_, account)| account == &key) {
                ensure!(
                    &owner == expected && addresses::encode(&token.mint) == self.lp,
                    "Thru AMM derived receipt owner/mint mismatch"
                );
            }
            if token.amount == 0 || addresses::encode(&token.mint) != self.lp {
                continue;
            }
            if !self.wallets.iter().any(|(wallet, _)| wallet == &owner) {
                continue;
            }
            let balance = balances.entry(owner).or_default();
            balance.0 += token.amount;
            balance.1.push(key);
        }
        for (wallet, (raw, mut keys)) in balances {
            ensure!(
                raw <= BigInt::from(u64_at(&lp.data, 2)?),
                "Thru AMM owned LP balance exceeds mint supply"
            );
            keys.extend([
                self.address.clone(),
                self.lp.clone(),
                self.vault_one.clone(),
                self.vault_two.clone(),
            ]);
            let details = format!(
                "Pool {} · LP mint {}\n\
     Pool reserves (not wallet quantities): {} atoms of {}; {} atoms of {}\n\
     LP mint supply {} atoms · locked LP supply {} atoms\n\
     Exact owned LP shares are tracked once. Underlying redemption amounts are not calculated: the deployment's locked-liquidity redemption convention is not verified. Betanet shares remain unpriced.",
                self.address,
                self.lp,
                one.amount,
                self.mint_one,
                two.amount,
                self.mint_two,
                u64_at(&lp.data, 2)?,
                self.locked
            );
            out.drafts.push(Draft {
                kind: Kind::Amm,
                wallet,
                id: self.address.clone(),
                name: "AMM LP shares".into(),
                denomination: self.lp.clone(),
                raw: Some(raw),
                claims: Vec::new(),
                accounts: keys,
                details,
                error: None,
            });
        }
        Ok(())
    }
}
