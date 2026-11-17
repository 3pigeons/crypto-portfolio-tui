//! Protocol quantities are collected first; shared metadata and prices are
//! applied afterwards, using the same canonical block as wallet balances.
pub mod aave;
mod batched;
mod claims;
pub mod compound;
pub mod convex;
pub mod curvance;
pub mod curve;
pub(crate) mod discovery;
pub mod fluid;
pub mod fluid_abi;
pub mod gmx;
pub mod math;
pub mod morpho;
pub mod neverland;
pub mod pendle;
mod readers;
#[cfg(test)]
mod scheduling_tests;
pub mod uniswap;
pub mod uniswap_v4;
pub mod vaults;
pub mod venus;
mod wallet_discovery;
mod wallet_indexes;
mod wallet_inventory;

use super::{
    Evm,
    abi::{Call3, CallResult},
    bootstrap::Registry,
    rpc::Block,
};
use crate::scheduling;
use alloy_primitives::{Address, U256};
use alloy_sol_types::SolCall;
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

pub(in crate::chains) struct Leg {
    pub mint: String,
    pub amount: U256,
    pub kind: &'static str,
}

pub(in crate::chains) struct ProtocolPosition {
    pub wallet: usize,
    pub protocol: &'static str,
    pub id: String,
    pub name: String,
    pub legs: Vec<Leg>,
    pub accounts: Vec<String>,
    pub details: String,
    pub liquidation_ltv: Option<Decimal>,
    pub ignored: bool,
    pub valuation_error: Option<String>,
}

#[derive(Default)]
pub(in crate::chains) struct ProtocolRead {
    pub prices: BTreeMap<String, super::prices::Price>,
    pub positions: Vec<ProtocolPosition>,
    pub receipts: BTreeSet<String>,
    pub notices: Vec<String>,
}

impl ProtocolRead {
    fn extend(&mut self, other: Self) {
        self.prices.extend(other.prices);
        self.positions.extend(other.positions);
        self.receipts.extend(other.receipts);
        self.notices.extend(other.notices);
    }
}

impl ProtocolPosition {
    pub(in crate::chains) fn new(
        wallet: usize,
        protocol: &'static str,
        id: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            wallet,
            protocol,
            id: id.into(),
            name: name.into(),
            legs: Vec::new(),
            accounts: Vec::new(),
            details: String::new(),
            liquidation_ltv: None,
            ignored: false,
            valuation_error: None,
        }
    }
    pub(in crate::chains) fn add(
        &mut self,
        mint: impl Into<String>,
        amount: U256,
        kind: &'static str,
    ) {
        if amount != U256::ZERO {
            self.legs.push(Leg {
                mint: mint.into(),
                amount,
                kind,
            });
        }
    }
}

pub(super) fn address(value: Address) -> String {
    format!("{value:#x}")
}
pub(in crate::chains) fn call(target: &str, method: impl SolCall) -> Result<Call3> {
    Ok(Call3 {
        target: Address::from_str(target)?,
        allowFailure: false,
        callData: method.abi_encode().into(),
    })
}
pub(in crate::chains) fn decode<T: SolCall>(result: &CallResult) -> Result<T::Return> {
    ensure!(result.success, "EVM protocol read failed: {}", T::SIGNATURE);
    T::abi_decode_returns_validate(&result.returnData)
        .with_context(|| format!("EVM protocol decoding {}", T::SIGNATURE))
}

impl Evm {
    pub(super) async fn read_protocol_catalogs(
        &self,
    ) -> Result<(Vec<discovery::CurvePool>, Vec<discovery::PendleMarket>)> {
        let curve = async {
            if self.config.protocols.curve || self.config.protocols.convex {
                Ok(self.bootstrap_curve_catalog().await?.as_ref().clone())
            } else {
                Ok::<_, anyhow::Error>(Vec::new())
            }
        };
        let pendle = async {
            if self.config.protocols.pendle {
                Ok(self.bootstrap_pendle_catalog().await?.as_ref().clone())
            } else {
                Ok::<_, anyhow::Error>(Vec::new())
            }
        };
        scheduling::parallel(("Curve catalog", curve), ("Pendle catalog", pendle)).await
    }

    async fn expand_shared_receipts(
        &self,
        read: &mut ProtocolRead,
        vaults: &[vaults::VaultSpec],
        curves: &[discovery::CurvePool],
        registry: &mut Registry,
        block: &Block,
    ) -> Result<()> {
        for _ in 0..8 {
            let before: Vec<_> = read
                .positions
                .iter()
                .flat_map(|p| &p.legs)
                .map(|l| (l.mint.clone(), l.amount, l.kind))
                .collect();
            self.expand_vault_legs(read, vaults, registry, block)
                .await?;
            self.expand_curve_legs(read, curves, registry, block)
                .await?;
            let after: Vec<_> = read
                .positions
                .iter()
                .flat_map(|p| &p.legs)
                .map(|l| (l.mint.clone(), l.amount, l.kind))
                .collect();
            if before == after {
                return Ok(());
            }
        }
        anyhow::bail!("Cross-protocol receipt nesting exceeds eight layers")
    }
}
