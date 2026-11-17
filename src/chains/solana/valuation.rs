//! Apply common Jupiter/NAV quotes to protocol components and subtract debt.
use super::{Solana, jupiter::Prices};
use crate::model::SourceSnapshot;
use rust_decimal::Decimal;
impl Solana {
    pub fn value_liquidity(&self, source: &mut SourceSnapshot, prices: &Prices, current_slot: u64) {
        self.value_components(source, prices, current_slot);
    }

    pub fn value_components(
        &self,
        source: &mut SourceSnapshot,
        prices: &Prices,
        current_slot: u64,
    ) {
        for position in &mut source.positions {
            let mut assets = Some(Decimal::ZERO);
            let mut debt = Some(Decimal::ZERO);
            for component in &mut position.components {
                let quote = prices.get(&component.mint).filter(|p| {
                    (component.trust.accepted() || component.kind == "debt")
                        && p.fresh(current_slot, self.config.jupiter.max_price_age_slots)
                });
                component.price_slot = prices.get(&component.mint).map(|p| p.block_id);
                component.price_source = quote.map(|p| {
                    p.provenance
                        .clone()
                        .unwrap_or_else(|| "Jupiter Price V3".into())
                });
                component.price_usd = quote.map(|p| p.usd);
                component.value_usd = quote.and_then(|p| component.amount.checked_mul(p.usd));
                let total = if component.kind == "debt" {
                    &mut debt
                } else {
                    &mut assets
                };
                *total = (*total)
                    .zip(component.value_usd)
                    .and_then(|(a, b)| a.checked_add(b));
            }
            if position.valuation_error.is_some() {
                assets = None;
                debt = None;
            }
            position.assets_usd = assets;
            position.debt_usd = debt;
            position.net_usd = assets.zip(debt).and_then(|(a, b)| a.checked_sub(b));
            if position.components.iter().any(|c| c.kind == "debt") {
                position.ltv = assets
                    .zip(debt)
                    .filter(|(a, _)| *a > Decimal::ZERO)
                    .and_then(|(a, b)| b.checked_div(a));
            }
            if position.net_usd.is_none() && !position.ignored && position.valuation_error.is_none()
            {
                source.notices.push(format!(
                    "{} has an unverified or unpriced underlying; entire position is unpriced",
                    position.name
                ));
            }
            let breakdown = position
                .components
                .iter()
                .map(|c| {
                    format!(
                        "{} {} {}{} · mint {} · {}",
                        c.kind,
                        c.amount.normalize(),
                        c.symbol,
                        c.value_usd
                            .map(|v| format!(" (${:.2})", v.round_dp(2)))
                            .unwrap_or_else(|| " (unpriced)".into()),
                        c.mint,
                        c.price_source.as_deref().unwrap_or("No fresh price")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            position.details.push_str(&format!("\n{breakdown}"));
            if let Some(error) = &position.valuation_error {
                position.details.push_str(&format!("\n{error}"));
            }
        }
    }
}
