//! Checked little-endian fields from the official @thru/programs ABIs.
use crate::chains::thru::{accounts::Account, addresses};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

pub(super) fn bytes<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N]> {
    data.get(
        offset
            ..offset
                .checked_add(N)
                .context("Thru field offset overflow")?,
    )
    .context("Truncated Thru protocol account")?
    .try_into()
    .map_err(Into::into)
}
pub(super) fn u32_at(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(bytes(data, offset)?))
}
pub(super) fn u64_at(data: &[u8], offset: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(bytes(data, offset)?))
}
pub(super) fn key(data: &[u8], offset: usize) -> Result<String> {
    Ok(addresses::encode(&bytes(data, offset)?))
}
pub(super) fn owned<'a>(
    accounts: &'a BTreeMap<String, Account>,
    key: &str,
    program: &str,
) -> Result<&'a [u8]> {
    let account = accounts
        .get(key)
        .context("Missing required Thru protocol account")?;
    ensure!(
        !account.deleted()
            && account.flags & 1 == 0
            && account.owner == addresses::decode(program)?,
        "Thru protocol account owner/type changed"
    );
    Ok(&account.data)
}
pub(super) fn vault(
    accounts: &BTreeMap<String, Account>,
    key: &str,
    authority: &str,
) -> Result<crate::chains::thru::accounts::TokenAccount> {
    let account = accounts.get(key).context("Missing Thru protocol vault")?;
    ensure!(!account.deleted(), "Deleted Thru protocol vault");
    let token = account.token()?;
    ensure!(
        token.owner == addresses::decode(authority)?,
        "Thru protocol vault authority mismatch"
    );
    Ok(token)
}
