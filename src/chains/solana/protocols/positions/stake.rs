//! Native stake belongs to the withdrawal authority, independent of delegation.
use crate::chains::solana::protocols::{
    lending::CLOCK,
    lp::{Accounts, accounts::Bytes, required},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
pub const PROGRAM: &str = "Stake11111111111111111111111111111111111111";
pub struct Stake {
    pub owner: String,
    pub lamports: u64,
    pub details: String,
}
impl Stake {
    pub fn read(accounts: &Accounts, address: &str) -> Result<Self> {
        let a = required(accounts, address)?;
        ensure!(
            a["owner"].as_str() == Some(PROGRAM),
            "Unexpected native stake program owner"
        );
        let lamports = a["lamports"].as_u64().context("Stake lamports missing")?;
        let info = &a["data"]["parsed"]["info"];
        let (owner, staker, rent, lock_time, lock_epoch, custodian, delegation) = if info
            .is_object()
        {
            let kind = a["data"]["parsed"]["type"]
                .as_str()
                .context("Missing stake state")?;
            ensure!(
                ["initialized", "delegated"].contains(&kind),
                "Unsupported native stake state"
            );
            let meta = &info["meta"];
            (
                string(&meta["authorized"]["withdrawer"])?,
                string(&meta["authorized"]["staker"])?,
                meta["rentExemptReserve"]
                    .as_u64()
                    .or_else(|| meta["rentExemptReserve"].as_str()?.parse::<u64>().ok())
                    .context("Stake rent reserve missing")?,
                meta["lockup"]["unixTimestamp"]
                    .as_i64()
                    .context("Stake lockup timestamp missing")?,
                meta["lockup"]["epoch"]
                    .as_u64()
                    .context("Stake lockup epoch missing")?,
                string(&meta["lockup"]["custodian"])?,
                info["stake"]["delegation"].to_string(),
            )
        } else {
            let b = Bytes::account(a, PROGRAM, None)?;
            ensure!(
                [1, 2].contains(&b.u32(0)?),
                "Unsupported native stake state"
            );
            (
                b.key(44)?,
                b.key(12)?,
                b.u64(4)?,
                b.i64(76)?,
                b.u64(84)?,
                b.key(92)?,
                if b.u32(0)? == 2 {
                    format!(
                        "validator {} · delegated {} lamports · activation epoch {} · deactivation epoch {}",
                        b.key(124)?,
                        b.u64(156)?,
                        b.u64(164)?,
                        b.u64(172)?
                    )
                } else {
                    "initialized; not delegated".into()
                },
            )
        };
        let clock = required(accounts, CLOCK)?;
        let clock_info = &clock["data"]["parsed"]["info"];
        let (epoch, time) = if clock_info.is_object() {
            (
                clock_info["epoch"]
                    .as_u64()
                    .context("Clock epoch missing")?,
                clock_info["unixTimestamp"]
                    .as_i64()
                    .context("Clock time missing")?,
            )
        } else {
            let b = Bytes::account(clock, "Sysvar1111111111111111111111111111111111111", None)?;
            (b.u64(16)?, b.i64(32)?)
        };
        let locked = time < lock_time || epoch < lock_epoch;
        Ok(Self {
            owner,
            lamports,
            details: format!(
                "Native stake {address} · staking authority {staker}\n{delegation}\nFull account balance includes refundable rent ({rent} lamports) and credited staking rewards. Lockup {} · custodian {custodian}; this valuation does not imply immediate withdrawal availability.",
                if locked { "in force" } else { "expired/unset" }
            ),
        })
    }
}
fn string(v: &Value) -> Result<String> {
    Ok(v.as_str()
        .context("Missing native stake authority")?
        .to_owned())
}
