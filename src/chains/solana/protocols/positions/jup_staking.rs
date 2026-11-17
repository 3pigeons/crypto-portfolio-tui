//! Jupiter DAO's locked-voter escrow. All claims use principal recorded by the
//! program, including outstanding partial withdrawals, never vote weight or
//! unsolicited transfers into its token vault.
use crate::chains::solana::{
    TOKEN_PROGRAM,
    protocols::{
        lending::CLOCK,
        lp::{
            Accounts,
            accounts::{Bytes, key_bytes, pda},
            raw_amount, required, token_info,
        },
    },
};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeSet;

pub const PROGRAM: &str = "voTpe3tHQ7AjQHMapgSue2HJFAh2cGsdokqN3XqmVSj";
pub const BASE: &str = "bJ1TRoFo2P6UHVwqdiipp6Qhp2HaaHpLowZ5LHet8Gm";
pub const JUP_MINT: &str = "JUPyiwrYJFskUPiHa7hkeR8VUtAeFoSYbKedZNsDvCN";
const ASSOCIATED_TOKEN_PROGRAM: &str = "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL";

pub fn locker_key() -> Result<String> {
    pda(PROGRAM, &[b"Locker", &key_bytes(BASE)?])
}
pub fn escrow_key(wallet: &str) -> Result<String> {
    pda(
        PROGRAM,
        &[b"Escrow", &key_bytes(&locker_key()?)?, &key_bytes(wallet)?],
    )
}
pub fn vault_key(escrow: &str) -> Result<String> {
    pda(
        ASSOCIATED_TOKEN_PROGRAM,
        &[
            &key_bytes(escrow)?,
            &key_bytes(TOKEN_PROGRAM)?,
            &key_bytes(JUP_MINT)?,
        ],
    )
}

struct Escrow {
    owner: String,
    vault: String,
    amount: u64,
    partial: u64,
    started_at: i64,
    ends_at: i64,
    delegate: String,
    max_lock: bool,
}
impl Escrow {
    fn read(accounts: &Accounts, address: &str) -> Result<Self> {
        let b = Bytes::account(required(accounts, address)?, PROGRAM, Some("Escrow"))?;
        ensure!(
            b.0.len() == 322,
            "Unsupported Jupiter staking escrow layout"
        );
        let owner = b.key(40)?;
        let vault = b.key(73)?;
        ensure!(
            b.key(8)? == locker_key()? && address == escrow_key(&owner)?,
            "Jupiter staking escrow owner/PDA mismatch"
        );
        ensure!(
            vault == vault_key(address)?,
            "Jupiter staking vault address mismatch"
        );
        let max_lock = b.u8(161)?;
        ensure!(max_lock <= 1, "Invalid Jupiter staking lock flag");
        let started_at = b.i64(113)?;
        let ends_at = b.i64(121)?;
        ensure!(
            started_at >= 0 && ends_at >= 0,
            "Invalid Jupiter staking lock time"
        );
        Ok(Self {
            owner,
            vault,
            amount: b.u64(105)?,
            partial: b.u64(162)?,
            started_at,
            ends_at,
            delegate: b.key(129)?,
            max_lock: max_lock == 1,
        })
    }
    fn total(&self) -> Result<u64> {
        self.amount
            .checked_add(self.partial)
            .context("Jupiter staking principal overflow")
    }
}

pub(crate) fn dependencies(address: &str, accounts: &Accounts) -> Result<BTreeSet<String>> {
    let mut keys = BTreeSet::from([address.into(), locker_key()?, JUP_MINT.into(), CLOCK.into()]);
    if accounts.get(address).is_some_and(|a| !a.is_null()) {
        let escrow = Escrow::read(accounts, address)?;
        // An empty escrow may exist before its ATA has ever been created.
        if escrow.total()? > 0 {
            keys.insert(escrow.vault);
        }
    } else {
        // The vault is derivable, so fetch it with the escrow in the first batch.
        keys.insert(vault_key(address)?);
    }
    Ok(keys)
}

pub struct StakingClaim {
    pub owner: String,
    pub amount: u64,
    pub partial: u64,
    pub kind: &'static str,
    pub details: String,
}
impl StakingClaim {
    pub(crate) fn read(accounts: &Accounts, address: &str, now: u64) -> Result<Self> {
        let escrow = Escrow::read(accounts, address)?;
        let locker = Bytes::account(required(accounts, &locker_key()?)?, PROGRAM, Some("Locker"))?;
        ensure!(
            locker.key(8)? == BASE && locker.key(41)? == JUP_MINT,
            "Jupiter staking locker base/mint mismatch"
        );
        let mint = required(accounts, JUP_MINT)?;
        ensure!(
            mint["owner"].as_str() == Some(TOKEN_PROGRAM)
                && mint["data"]["parsed"]["type"].as_str() == Some("mint")
                && mint["data"]["parsed"]["info"]["decimals"].as_u64() == Some(6),
            "Jupiter staking requires the canonical six-decimal JUP mint"
        );
        let total = escrow.total()?;
        if total > 0 {
            let vault = required(accounts, &escrow.vault)?;
            let info =
                token_info(vault).context("Jupiter staking vault is not a parsed token account")?;
            ensure!(
                vault["owner"].as_str() == Some(TOKEN_PROGRAM)
                    && info["owner"].as_str() == Some(address)
                    && info["mint"].as_str() == Some(JUP_MINT),
                "Jupiter staking vault mint/authority mismatch"
            );
            ensure!(
                raw_amount(info)? >= total,
                "Jupiter staking vault does not cover recorded principal"
            );
        }
        let kind = if escrow.max_lock {
            "staked"
        } else if escrow.ends_at as u64 <= now {
            "withdrawable"
        } else {
            "unstaking"
        };
        let lock = if escrow.max_lock {
            "maximum lock enabled".to_owned()
        } else {
            format!(
                "unlock timestamp {} · {}",
                escrow.ends_at,
                if kind == "withdrawable" {
                    "withdrawable"
                } else {
                    "cooldown"
                }
            )
        };
        let details = format!(
            "Jupiter governance escrow {address}\nRecorded raw principal {} + pending partial withdrawals {} · {lock}\nStake start timestamp {} · vote delegate {} (ownership follows escrow owner)\nPending partial withdrawals are included once; individual request unlock dates and unclaimed ASR rewards are excluded.",
            escrow.amount, escrow.partial, escrow.started_at, escrow.delegate
        );
        Ok(Self {
            owner: escrow.owner,
            amount: escrow.amount,
            partial: escrow.partial,
            kind,
            details,
        })
    }
}
