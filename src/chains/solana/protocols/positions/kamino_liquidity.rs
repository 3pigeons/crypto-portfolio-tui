//! Kamino strategy shares: recorded idle inventory plus the strategy's live DEX position.
use crate::chains::solana::protocols::{
    lending::math::*,
    lp::{
        self, Accounts, DiscoveredPosition,
        accounts::{Bytes, Pool, PositionKind, PositionState, Protocol, key_bytes, pda},
        raw_amount, required, token_info,
    },
};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeSet;
pub const PROGRAM: &str = "6LtLpnUFNByNXLyCoK9wA2MykKAmQNZKBdY8s47dehDc";
pub const FARMS: &str = "FarmsPZpWu9i7Kky8tPN37rs2TpmMrAZrC7S7vJa91Hr";
const ZERO: &str = "11111111111111111111111111111111";

#[derive(Debug)]
pub(crate) struct UnsupportedFarmConversion(&'static str);
impl std::fmt::Display for UnsupportedFarmConversion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for UnsupportedFarmConversion {}
pub fn get(accounts: &Accounts, key: &str) -> Result<Bytes> {
    Bytes::account(required(accounts, key)?, PROGRAM, Some("WhirlpoolStrategy"))
}
pub fn dex_plan(b: &Bytes) -> Result<Option<DiscoveredPosition>> {
    if [ZERO, b.key(72)?.as_str()].contains(&b.key(272)?.as_str()) {
        return Ok(None);
    }
    let protocol = match b.u64(1544)? {
        0 => Protocol::Orca,
        1 => Protocol::RayClmm,
        2 => Protocol::Dlmm,
        _ => anyhow::bail!("Unsupported Kamino strategy DEX"),
    };
    Ok(Some(DiscoveredPosition {
        protocol,
        program: protocol.program().into(),
        address: b.key(272)?,
        pool: b.key(112)?,
        receipt: None,
        bundle: None,
    }))
}
pub fn dependencies(address: &str, accounts: &Accounts) -> Result<BTreeSet<String>> {
    let b = get(accounts, address)?;
    let mut keys = BTreeSet::from([
        address.into(),
        b.key(544)?,
        b.key(576)?,
        b.key(720)?,
        b.key(400)?,
        b.key(432)?,
        b.key(40)?,
    ]);
    if let Some(p) = dex_plan(&b)? {
        keys.extend([p.pool.clone(), p.address.clone()]);
        if p.protocol != Protocol::Dlmm {
            keys.insert(b.key(368)?);
            keys.insert(b.key(304)?);
        }
        if accounts.get(&p.pool).is_some_and(|v| !v.is_null())
            && accounts.get(&p.address).is_some_and(|v| !v.is_null())
        {
            keys.extend(lp::dependencies(&p, accounts)?);
        }
    }
    Ok(keys)
}
pub fn farm_user(accounts: &Accounts, key: &str) -> Result<Bytes> {
    Bytes::account(required(accounts, key)?, FARMS, Some("UserState"))
}
pub fn farm(accounts: &Accounts, key: &str) -> Result<Bytes> {
    Bytes::account(required(accounts, key)?, FARMS, Some("FarmState"))
}
pub(crate) fn farm_principal(user: &Bytes) -> Result<num_bigint::BigUint> {
    Ok(big(user.u128(408)?) + big(user.u128(424)?) + big(user.u128(448)?))
}
pub fn shares(
    accounts: &Accounts,
    address: &str,
    user_keys: &[String],
    wallet: &str,
    receipt: &str,
) -> Result<u64> {
    let b = get(accounts, address)?;
    let mut total = 0u64;
    for a in accounts.values() {
        if let Some(i) = token_info(a)
            && i["owner"].as_str() == Some(wallet)
            && i["mint"].as_str() == Some(receipt)
        {
            total = total
                .checked_add(raw_amount(i)?)
                .context("Kamino share balance overflow")?;
        }
    }
    let mut seen_users = BTreeSet::new();
    let mut unsupported = None;
    for key in user_keys {
        ensure!(seen_users.insert(key), "Duplicate Kamino farm user");
        let Some(a) = accounts.get(key).filter(|v| !v.is_null()) else {
            continue;
        };
        let u = Bytes::account(a, FARMS, Some("UserState"))?;
        if u.key(48)? != wallet {
            continue;
        }
        let held = farm_principal(&u)?;
        // Closed positions can leave their UserState allocated indefinitely.
        // Its farm's conversion model cannot affect a zero-principal claim.
        if held == big(0u8) {
            continue;
        }
        let farm_key = u.key(16)?;
        let f = farm(accounts, &farm_key)?;
        ensure!(
            farm_key == b.key(2120)? && f.key(72)? == receipt,
            "Kamino farm/strategy receipt mismatch"
        );
        let (user_delegated, farm_delegated) = (u.u8(80)?, f.u8(7362)?);
        ensure!(
            user_delegated <= 1 && farm_delegated <= 1 && user_delegated == farm_delegated,
            "Invalid or inconsistent Kamino farm delegation flags"
        );
        if farm_delegated != 0 {
            unsupported = Some(
                "Delegated Kamino farm principal has an unsupported share conversion; total vault claim remains unknown",
            );
            continue;
        }
        if big(f.u64(7248)?) * big(super::save::WAD) != big(f.u128(7408)?)
            || big(f.u64(7440)?) * big(super::save::WAD) != big(f.u128(7424)?)
        {
            unsupported = Some(
                "Non-unit/slashed Kamino farm principal has an unsupported share conversion; total vault claim remains unknown",
            );
            continue;
        }
        total = total
            .checked_add(u64_value(held / big(super::save::WAD))?)
            .context("Kamino farm share overflow")?;
    }
    if let Some(reason) = unsupported {
        bail!(UnsupportedFarmConversion(reason));
    }
    Ok(total)
}
pub struct VaultHoldings {
    pub mints: [String; 2],
    pub principal: [u64; 2],
    pub fees: [u64; 2],
    pub notices: Vec<String>,
}
pub fn quantities(
    accounts: &Accounts,
    address: &str,
    receipt: &str,
    shares: u64,
) -> Result<VaultHoldings> {
    let b = get(accounts, address)?;
    ensure!(
        b.key(720)? == receipt
            && b.key(760)? == pda(PROGRAM, &[b"authority", &key_bytes(receipt)?])?,
        "Kamino strategy share mint/authority mismatch"
    );
    let mints = [b.key(544)?, b.key(576)?];
    let mut total = [b.u64(624)?, b.u64(632)?];
    for i in 0..2 {
        let v = required(accounts, &b.key(400 + i * 32)?)?;
        let info = token_info(v).context("Kamino idle vault is not a token account")?;
        ensure!(
            info["mint"].as_str() == Some(&mints[i])
                && info["owner"].as_str() == Some(b.key(72)?.as_str())
                && raw_amount(info)? >= total[i],
            "Kamino idle vault balance/ownership mismatch"
        );
        let expected = b.u64(608 + i * 8)?;
        ensure!(
            required(accounts, &mints[i])?["data"]["parsed"]["info"]["decimals"].as_u64()
                == Some(expected),
            "Kamino underlying decimals mismatch"
        );
    }
    ensure!(
        required(accounts, receipt)?["data"]["parsed"]["info"]["decimals"].as_u64()
            == Some(b.u64(752)?),
        "Kamino share decimals mismatch"
    );
    let mut fees = [0u64; 2];
    let mut notices = Vec::new();
    if let Some(plan) = dex_plan(&b)? {
        let pool = Pool::parse(
            plan.protocol,
            &plan.program,
            required(accounts, &plan.pool)?,
        )?;
        let position = PositionState::parse(
            plan.protocol,
            &plan.program,
            required(accounts, &plan.address)?,
        )?;
        ensure!(
            pool.mints == mints && position.pool == plan.pool,
            "Kamino DEX pool/position mint mismatch"
        );
        if plan.protocol == Protocol::Dlmm {
            ensure!(
                matches!(&position.kind,PositionKind::Dlmm{owner,..} if *owner==b.key(72).unwrap_or_default()),
                "Kamino DLMM authority mismatch"
            );
        } else {
            let info = token_info(required(accounts, &b.key(368)?)?)
                .context("Missing strategy position receipt")?;
            ensure!(
                position.receipt.as_deref() == Some(b.key(304)?.as_str())
                    && info["mint"].as_str() == position.receipt.as_deref()
                    && info["owner"].as_str() == Some(b.key(72)?.as_str())
                    && raw_amount(info)? == 1,
                "Kamino strategy does not own the DEX position NFT"
            );
        }
        let (principal, pending, warnings) =
            lp::quantities(&plan, &pool, Some(&position), accounts, 1, &b.key(72)?)?;
        notices.extend(warnings);
        let global = Bytes::account(
            required(accounts, &b.key(40)?)?,
            PROGRAM,
            Some("GlobalConfig"),
        )?;
        let fee = b.u64(1144)?.max(global.u64(10488)?);
        ensure!(fee <= 10000, "Invalid Kamino performance fee");
        for i in 0..2 {
            total[i] = total[i]
                .checked_add(principal[i])
                .context("Kamino principal overflow")?;
            fees[i] = u64_value(big(pending[i]) * big(10000 - fee) / big(10000u32))?;
        }
    }
    let supply = b.u64(800)?;
    ensure!(
        supply > 0 && shares <= supply,
        "Invalid Kamino strategy share supply"
    );
    for i in 0..2 {
        total[i] = u64_value(big(total[i]) * big(shares) / big(supply))?;
        fees[i] = u64_value(big(fees[i]) * big(shares) / big(supply))?;
    }
    if [816, 872, 928]
        .iter()
        .any(|at| b.u64(*at).is_ok_and(|n| n > 0))
        || (0..3).any(|i| {
            [88, 96, 112]
                .iter()
                .any(|at| b.u64(1184 + i * 120 + at).is_ok_and(|n| n > 0))
        })
    {
        notices.push("Kamino separate reward-token balances/emissions are excluded".into());
    }
    Ok(VaultHoldings {
        mints,
        principal: total,
        fees,
        notices,
    })
}
