//! Reference-price protocol equity. Missing liability prices never become zero
//! debt, and wallet mint filters cannot hide lending liabilities.
use super::{Evm, abi::NATIVE_CURRENCY, prices::Price, refresh::Metadata};
use crate::model::Position;
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

impl Evm {
    pub(super) fn value_protocol_position(
        &self,
        position: &mut Position,
        prices: &BTreeMap<String, Price>,
        metadata: &BTreeMap<String, Metadata>,
    ) {
        if position.ignored {
            return;
        }
        let mut assets = Decimal::ZERO;
        let mut debt = Decimal::ZERO;
        let mut collateral = Decimal::ZERO;
        for component in &mut position.components {
            let result = (|| -> Result<Decimal> {
                ensure!(
                    component.trust.accepted() || component.kind == "debt",
                    "Underlying asset is outside the accepted token catalog"
                );
                let price = prices
                    .get(&component.mint)
                    .context("Missing protocol underlying quote")?;
                ensure!(
                    price.fresh(
                        &self.config.prices,
                        jiff::Timestamp::now().as_second() as u64
                    ),
                    "Stale protocol underlying quote"
                );
                if component.mint != NATIVE_CURRENCY
                    && let Some(decimals) = price.decimals
                {
                    ensure!(
                        metadata.get(&component.mint).and_then(|info| info.decimals)
                            == Some(decimals),
                        "Protocol quote decimals disagree with on-chain metadata"
                    );
                }
                let value = component
                    .amount
                    .checked_mul(price.usd)
                    .context("Protocol USD value overflow")?;
                component.price_usd = Some(price.usd);
                component.price_source = Some(price.description());
                component.value_usd = Some(value);
                Ok(value)
            })();
            match result {
                Ok(value) => {
                    let sum = if component.kind == "debt" {
                        &mut debt
                    } else {
                        &mut assets
                    };
                    match sum.checked_add(value) {
                        Some(value) => *sum = value,
                        None => {
                            position.valuation_error = Some("Protocol USD total overflow".into())
                        }
                    }
                    if component.kind == "collateral" {
                        match collateral.checked_add(value) {
                            Some(value) => collateral = value,
                            None => {
                                position.valuation_error =
                                    Some("Protocol collateral total overflow".into())
                            }
                        }
                    }
                }
                Err(error) => {
                    position.valuation_error = Some(format!("{}: {error:#}", component.mint))
                }
            }
            let value = component
                .value_usd
                .map(|value| format!("${value:.2}"))
                .unwrap_or_else(|| "unpriced".into());
            position.details.push_str(&format!(
                "\n{} {} {} ({value}) · contract {}",
                component.kind,
                component.amount.normalize(),
                component.symbol,
                component.mint
            ));
        }
        if position.valuation_error.is_none() {
            position.assets_usd = Some(assets);
            position.debt_usd = Some(debt);
            position.net_usd = assets.checked_sub(debt);
            if collateral > Decimal::ZERO {
                position.ltv = debt.checked_div(collateral);
            }
        }
    }
}
