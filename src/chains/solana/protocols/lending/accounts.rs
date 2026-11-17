//! Shared lending account validation, precision and clock decoding.
use crate::chains::solana::{
    TOKEN_2022_PROGRAM, TOKEN_PROGRAM,
    jupiter::Registry,
    protocols::lp::{Accounts, accounts::Bytes, raw_amount, required, token_info},
};
use anyhow::{Context, Result, ensure};

pub const CLOCK: &str = "SysvarC1ock11111111111111111111111111111111";
const SYSVAR: &str = "Sysvar1111111111111111111111111111111111111";
pub(super) fn get(accounts: &Accounts, key: &str, program: &str, name: &str) -> Result<Bytes> {
    Bytes::account(required(accounts, key)?, program, Some(name))
}

pub(crate) fn clock_time(
    accounts: &Accounts,
    slots: impl Into<crate::chains::solana::snapshot::Slots>,
) -> Result<u64> {
    let slots = slots.into();
    let account = required(accounts, CLOCK)?;
    ensure!(
        account["owner"].as_str() == Some(SYSVAR),
        "Unexpected snapshot clock owner"
    );
    let info = &account["data"]["parsed"]["info"];
    let (clock_slot, time) = if info.is_object() {
        (
            info["slot"].as_u64().context("Clock slot missing")?,
            info["unixTimestamp"]
                .as_i64()
                .context("Clock time missing")?,
        )
    } else {
        let b = Bytes::account(account, SYSVAR, None)?;
        (b.u64(0)?, b.i64(32)?)
    };
    ensure!(
        (slots.first..=slots.last).contains(&clock_slot) && time >= 0,
        "Clock is outside the final account observation range"
    );
    Ok(time as u64)
}

pub(super) fn mint_decimals(accounts: &Accounts, mint: &str) -> Result<u8> {
    let account = required(accounts, mint)?;
    ensure!(
        [TOKEN_PROGRAM, TOKEN_2022_PROGRAM].contains(&account["owner"].as_str().unwrap_or(""))
            && account["data"]["parsed"]["type"].as_str() == Some("mint"),
        "Lending underlying is not a parsed token mint"
    );
    let decimals = account["data"]["parsed"]["info"]["decimals"]
        .as_u64()
        .context("Lending mint decimals missing")?;
    ensure!(decimals <= 28, "Unsupported lending token precision");
    Ok(decimals as u8)
}

pub(super) fn receipt_amount(accounts: &Accounts, wallet: &str, mint: &str) -> Result<u64> {
    accounts
        .values()
        .filter_map(token_info)
        .filter(|info| {
            info["owner"].as_str() == Some(wallet) && info["mint"].as_str() == Some(mint)
        })
        .try_fold(0u64, |total, info| {
            total
                .checked_add(raw_amount(info)?)
                .context("Lending receipt amount overflow")
        })
}
pub(super) fn symbol(mint: &str, registry: Option<&Registry>) -> String {
    if mint == crate::chains::solana::SOL_MINT {
        "SOL".into()
    } else {
        registry
            .and_then(|r| r.tokens.get(mint))
            .map(|t| t.symbol.clone())
            .unwrap_or_else(|| format!("{}…", &mint[..4]))
    }
}
