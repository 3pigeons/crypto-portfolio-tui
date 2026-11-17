//! Layouts checked against the protocols' published programs/IDLs (see README).
//! All reads are bounded; a changed layout fails the refresh, never invents a balance.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use num_bigint::BigUint;
use serde_json::Value;
use sha2::{Digest, Sha256};
use solana_pubkey::Pubkey;
use std::str::FromStr;

pub const PUMP: &str = "pAMMBay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA";
pub const ORCA: &str = "whirLbMiicVdio4qvUfM5KAg6Ct8VwpYzGff3uctyCc";
pub const ORCA_IMMUTABLE: &str = "iwhrLHdsgrvmnwU8GF2FSmyabSMjfHwFGJAX2ufJ3ZN";
pub const RAY_CP: &str = "CPMMoo8L3F4NbTegBCKVNunggL7H1ZpdTHKxQB5qKP1C";
pub const RAY_CLMM: &str = "CAMMCzo5YL8w4VFF8KVHrK22GGUsp5VTaW7grrKgrWqK";
pub const RAY_AMM: &str = "675kPX9MHTjS2zt1qfr1NYHuzeLXfQM9H24wFSUt1Mp8";
pub const DLMM: &str = "LBUZKhRxPF3XUpBCjp4YzTKgLccjZhTSDM9YuVaPwxo";
pub const DAMM: &str = "cpamdpZCGKUy5JxQXB4dcpGPiikHawvSWAd6mEn1sGG";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Protocol {
    PumpSwap,
    Orca,
    RayCp,
    RayClmm,
    RayAmm,
    Dlmm,
    Damm,
}

impl Protocol {
    pub fn label(self) -> &'static str {
        match self {
            Self::PumpSwap => "PumpSwap",
            Self::Orca => "Orca",
            Self::RayCp => "Raydium CPMM",
            Self::RayClmm => "Raydium CLMM",
            Self::RayAmm => "Raydium AMM v4",
            Self::Dlmm => "Meteora DLMM",
            Self::Damm => "Meteora DAMM v2",
        }
    }
    pub fn program(self) -> &'static str {
        match self {
            Self::PumpSwap => PUMP,
            Self::Orca => ORCA,
            Self::RayCp => RAY_CP,
            Self::RayClmm => RAY_CLMM,
            Self::RayAmm => RAY_AMM,
            Self::Dlmm => DLMM,
            Self::Damm => DAMM,
        }
    }
}

pub fn discriminator(name: &str) -> [u8; 8] {
    Sha256::digest(format!("account:{name}").as_bytes())[..8]
        .try_into()
        .unwrap()
}

pub fn pda(program: &str, seeds: &[&[u8]]) -> Result<String> {
    Ok(
        Pubkey::try_find_program_address(seeds, &Pubkey::from_str(program)?)
            .context("Invalid LP PDA seeds")?
            .0
            .to_string(),
    )
}

pub fn key_bytes(key: &str) -> Result<[u8; 32]> {
    Ok(Pubkey::from_str(key)?.to_bytes())
}

#[derive(Clone, Debug)]
pub struct Bytes(pub Vec<u8>);
impl Bytes {
    pub fn account(account: &Value, program: &str, name: Option<&str>) -> Result<Self> {
        ensure!(
            account["owner"].as_str() == Some(program),
            "Unexpected LP account program owner"
        );
        let data = &account["data"];
        ensure!(
            data[1].as_str() == Some("base64"),
            "LP account must use base64 data"
        );
        let result = Self(STANDARD.decode(data[0].as_str().context("Missing LP account bytes")?)?);
        if let Some(name) = name {
            ensure!(
                result.slice(0, 8)? == discriminator(name),
                "Unexpected {name} discriminator"
            );
        }
        Ok(result)
    }
    pub fn slice(&self, offset: usize, size: usize) -> Result<&[u8]> {
        self.0
            .get(offset..offset.checked_add(size).context("LP layout overflow")?)
            .context("Truncated LP account layout")
    }
    pub fn u8(&self, o: usize) -> Result<u8> {
        Ok(self.slice(o, 1)?[0])
    }
    pub fn u16(&self, o: usize) -> Result<u16> {
        Ok(u16::from_le_bytes(self.slice(o, 2)?.try_into()?))
    }
    pub fn u64(&self, o: usize) -> Result<u64> {
        Ok(u64::from_le_bytes(self.slice(o, 8)?.try_into()?))
    }
    pub fn u128(&self, o: usize) -> Result<u128> {
        Ok(u128::from_le_bytes(self.slice(o, 16)?.try_into()?))
    }
    pub fn i32(&self, o: usize) -> Result<i32> {
        Ok(i32::from_le_bytes(self.slice(o, 4)?.try_into()?))
    }
    pub fn u32(&self, o: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.slice(o, 4)?.try_into()?))
    }
    pub fn i16(&self, o: usize) -> Result<i16> {
        Ok(i16::from_le_bytes(self.slice(o, 2)?.try_into()?))
    }
    pub fn i64(&self, o: usize) -> Result<i64> {
        Ok(i64::from_le_bytes(self.slice(o, 8)?.try_into()?))
    }
    pub fn key(&self, o: usize) -> Result<String> {
        Ok(bs58::encode(self.slice(o, 32)?).into_string())
    }
    pub fn big(&self, o: usize) -> Result<BigUint> {
        Ok(BigUint::from_bytes_le(self.slice(o, 32)?))
    }
}

#[derive(Clone, Debug)]
pub struct Pool {
    pub mints: [String; 2],
    pub kind: PoolKind,
}
#[derive(Clone, Debug)]
pub enum PoolKind {
    Constant {
        receipt: String,
        supply: u64,
        vaults: [String; 2],
        deductions: [u64; 2],
        open_orders: Option<(String, String, String)>,
    },
    Concentrated {
        sqrt: u128,
        tick: i32,
        spacing: u16,
        growth: [u128; 2],
    },
    Dlmm {
        rewards: bool,
    },
    Damm {
        sqrt: u128,
        min: u128,
        max: u128,
        liquidity: u128,
        compound: Option<[u64; 2]>,
        growth: [BigUint; 2],
        rewards: bool,
    },
}
impl Pool {
    pub fn parse(protocol: Protocol, program: &str, account: &Value) -> Result<Self> {
        use Protocol::*;
        let name = match protocol {
            PumpSwap | Damm => "Pool",
            Orca => "Whirlpool",
            RayCp | RayClmm => "PoolState",
            Dlmm => "LbPair",
            RayAmm => "",
        };
        let b = Bytes::account(account, program, (protocol != RayAmm).then_some(name))?;
        let pool = match protocol {
            PumpSwap => {
                let fees = if b.0.len() >= 287 {
                    [
                        0,
                        b.u64(271)?
                            .checked_add(b.u64(279)?)
                            .context("PumpSwap fee overflow")?,
                    ]
                } else {
                    [0, 0]
                };
                Self {
                    mints: [b.key(43)?, b.key(75)?],
                    kind: PoolKind::Constant {
                        receipt: b.key(107)?,
                        supply: b.u64(203)?,
                        vaults: [b.key(139)?, b.key(171)?],
                        deductions: fees,
                        open_orders: None,
                    },
                }
            }
            RayCp => {
                let fees = [
                    b.u64(341)?
                        .checked_add(b.u64(357)?)
                        .and_then(|v| v.checked_add(b.u64(397).unwrap_or(0)))
                        .context("CPMM fee overflow")?,
                    b.u64(349)?
                        .checked_add(b.u64(365)?)
                        .and_then(|v| v.checked_add(b.u64(405).unwrap_or(0)))
                        .context("CPMM fee overflow")?,
                ];
                Self {
                    mints: [b.key(168)?, b.key(200)?],
                    kind: PoolKind::Constant {
                        receipt: b.key(136)?,
                        supply: b.u64(333)?,
                        vaults: [b.key(72)?, b.key(104)?],
                        deductions: fees,
                        open_orders: None,
                    },
                }
            }
            RayAmm => {
                ensure!(
                    b.0.len() == 752 && b.u64(0)? > 0 && b.u64(0)? <= 7,
                    "Unsupported Raydium AMM layout/status"
                );
                Self {
                    mints: [b.key(400)?, b.key(432)?],
                    kind: PoolKind::Constant {
                        receipt: b.key(464)?,
                        supply: b.u64(720)?,
                        vaults: [b.key(336)?, b.key(368)?],
                        deductions: [b.u64(192)?, b.u64(200)?],
                        open_orders: Some((b.key(496)?, b.key(560)?, b.key(528)?)),
                    },
                }
            }
            Orca => Self {
                mints: [b.key(101)?, b.key(181)?],
                kind: PoolKind::Concentrated {
                    sqrt: b.u128(65)?,
                    tick: b.i32(81)?,
                    spacing: b.u16(41)?,
                    growth: [b.u128(165)?, b.u128(245)?],
                },
            },
            RayClmm => Self {
                mints: [b.key(73)?, b.key(105)?],
                kind: PoolKind::Concentrated {
                    sqrt: b.u128(253)?,
                    tick: b.i32(269)?,
                    spacing: b.u16(235)?,
                    growth: [b.u128(277)?, b.u128(293)?],
                },
            },
            Dlmm => Self {
                mints: [b.key(88)?, b.key(120)?],
                kind: PoolKind::Dlmm {
                    rewards: b.slice(264, 32)?.iter().any(|v| *v != 0)
                        || b.slice(408, 32)?.iter().any(|v| *v != 0),
                },
            },
            Damm => {
                let mode = b.u8(484)?;
                ensure!(mode <= 2, "Unsupported DAMM fee mode");
                let compound = if mode == 2 {
                    ensure!(
                        b.u8(696)? == 1,
                        "Unsupported DAMM compounding layout version"
                    );
                    Some([b.u64(680)?, b.u64(688)?])
                } else {
                    None
                };
                Self {
                    mints: [b.key(168)?, b.key(200)?],
                    kind: PoolKind::Damm {
                        sqrt: b.u128(456)?,
                        min: b.u128(424)?,
                        max: b.u128(440)?,
                        liquidity: b.u128(360)?,
                        compound,
                        growth: [b.big(488)?, b.big(520)?],
                        rewards: b.u8(728)? != 0 || b.u8(920)? != 0,
                    },
                }
            }
        };
        Ok(pool)
    }
}

#[derive(Clone, Debug)]
pub struct PositionState {
    pub pool: String,
    pub receipt: Option<String>,
    pub kind: PositionKind,
}
#[derive(Clone, Debug)]
pub enum PositionKind {
    Concentrated {
        liquidity: u128,
        lower: i32,
        upper: i32,
        checkpoint: [u128; 2],
        owed: [u64; 2],
        reward_owed: bool,
    },
    Dlmm {
        owner: String,
        lower: i32,
        upper: i32,
        fee_owner: String,
        data: Bytes,
    },
    Damm {
        liquidity: u128,
        permanent: u128,
        checkpoint: [BigUint; 2],
        owed: [u64; 2],
    },
}
impl PositionState {
    pub fn parse(protocol: Protocol, program: &str, account: &Value) -> Result<Self> {
        let name = match protocol {
            Protocol::Orca | Protocol::Damm => "Position",
            Protocol::RayClmm => "PersonalPositionState",
            Protocol::Dlmm => "PositionV2",
            _ => anyhow::bail!("Protocol has no separate position account"),
        };
        let b = Bytes::account(account, program, Some(name))?;
        Ok(match protocol {
            Protocol::Orca => Self {
                pool: b.key(8)?,
                receipt: Some(b.key(40)?),
                kind: PositionKind::Concentrated {
                    liquidity: b.u128(72)?,
                    lower: b.i32(88)?,
                    upper: b.i32(92)?,
                    checkpoint: [b.u128(96)?, b.u128(120)?],
                    owed: [b.u64(112)?, b.u64(136)?],
                    reward_owed: (0..3).any(|i| b.u64(160 + i * 24).is_ok_and(|v| v > 0)),
                },
            },
            Protocol::RayClmm => Self {
                pool: b.key(41)?,
                receipt: Some(b.key(9)?),
                kind: PositionKind::Concentrated {
                    liquidity: b.u128(81)?,
                    lower: b.i32(73)?,
                    upper: b.i32(77)?,
                    checkpoint: [b.u128(97)?, b.u128(113)?],
                    owed: [b.u64(129)?, b.u64(137)?],
                    reward_owed: (0..3).any(|i| b.u64(161 + i * 24).is_ok_and(|v| v > 0)),
                },
            },
            Protocol::Dlmm => {
                let lower = b.i32(7912)?;
                let upper = b.i32(7916)?;
                ensure!(
                    upper >= lower && i64::from(upper) - i64::from(lower) < 1400,
                    "Unsupported DLMM position width"
                );
                b.slice(0, 8120 + (upper - lower + 1 - 70).max(0) as usize * 112)?;
                Self {
                    pool: b.key(8)?,
                    receipt: None,
                    kind: PositionKind::Dlmm {
                        owner: b.key(40)?,
                        lower,
                        upper,
                        fee_owner: b.key(8001)?,
                        data: b,
                    },
                }
            }
            Protocol::Damm => Self {
                pool: b.key(8)?,
                receipt: Some(b.key(40)?),
                kind: PositionKind::Damm {
                    liquidity: b
                        .u128(152)?
                        .checked_add(b.u128(168)?)
                        .context("DAMM liquidity overflow")?,
                    permanent: b.u128(184)?,
                    checkpoint: [b.big(72)?, b.big(104)?],
                    owed: [b.u64(136)?, b.u64(144)?],
                },
            },
            _ => unreachable!(),
        })
    }
}

pub fn tick_address(
    protocol: Protocol,
    program: &str,
    pool: &str,
    tick: i32,
    spacing: u16,
) -> Result<String> {
    ensure!(
        spacing > 0 && (-443636..=443636).contains(&tick),
        "Invalid LP tick/spacing"
    );
    let size = if protocol == Protocol::Orca { 88 } else { 60 };
    let start = tick.div_euclid(i32::from(spacing) * size) * i32::from(spacing) * size;
    let pool = key_bytes(pool)?;
    if protocol == Protocol::Orca {
        pda(
            program,
            &[b"tick_array", &pool, start.to_string().as_bytes()],
        )
    } else {
        pda(program, &[b"tick_array", &pool, &start.to_be_bytes()])
    }
}

pub fn tick_growth(
    account: &Value,
    protocol: Protocol,
    program: &str,
    pool: &str,
    tick: i32,
    spacing: u16,
) -> Result<[u128; 2]> {
    let b = Bytes::account(account, program, None)?;
    if protocol == Protocol::Orca {
        let start = b.i32(8)?;
        let offset = tick.checked_sub(start).context("Invalid tick start")?;
        ensure!(
            offset >= 0 && offset % i32::from(spacing) == 0 && offset / i32::from(spacing) < 88,
            "Tick outside Orca array"
        );
        let index = (offset / i32::from(spacing)) as usize;
        if b.slice(0, 8)? == discriminator("TickArray") {
            ensure!(b.key(9956)? == pool, "Orca tick array pool mismatch");
            let at = 12 + index * 113;
            Ok([b.u128(at + 33)?, b.u128(at + 49)?])
        } else {
            ensure!(
                b.slice(0, 8)? == discriminator("DynamicTickArray") && b.key(12)? == pool,
                "Invalid Orca dynamic tick array"
            );
            let mut at = 60;
            for i in 0..=index {
                let tag = b.u8(at)?;
                ensure!(tag <= 1, "Invalid Orca dynamic tick tag");
                if i == index {
                    return if tag == 0 {
                        Ok([0, 0])
                    } else {
                        Ok([b.u128(at + 33)?, b.u128(at + 49)?])
                    };
                }
                at += if tag == 0 { 1 } else { 113 };
            }
            unreachable!()
        }
    } else {
        ensure!(
            b.slice(0, 8)? == discriminator("TickArrayState") && b.key(8)? == pool,
            "Invalid Raydium tick array"
        );
        let offset = tick.checked_sub(b.i32(40)?).context("Invalid tick start")?;
        ensure!(
            offset >= 0 && offset % i32::from(spacing) == 0 && offset / i32::from(spacing) < 60,
            "Tick outside Raydium array"
        );
        let at = 44 + (offset / i32::from(spacing)) as usize * 168;
        ensure!(b.i32(at)? == tick, "Raydium tick index mismatch");
        Ok([b.u128(at + 36)?, b.u128(at + 52)?])
    }
}
