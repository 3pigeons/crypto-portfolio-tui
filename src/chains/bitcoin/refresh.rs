//! Complete API balances publish together, with one shared reference quote.
//! Balance observation times remain per address; no block cursor is invented.
use super::{Bitcoin, api::Balance};
use crate::{
    config::bitcoin::NATIVE_BTC,
    model::{Position, SourceSnapshot, TokenTrust},
    scheduling::{self, collection},
};
use anyhow::{Context, Result};
use jiff::Timestamp;
use rust_decimal::Decimal;

impl Bitcoin {
    pub(super) async fn refresh_snapshot(&self, cursor: u64) -> Result<Vec<SourceSnapshot>> {
        collection::run_if_unscoped(self.collect_snapshot(cursor)).await?
    }

    async fn collect_snapshot(&self, cursor: u64) -> Result<Vec<SourceSnapshot>> {
        self.ensure_network().await?;
        collection::stage("Reading Bitcoin balances");
        let (balances, quote) = scheduling::settle(
            (
                "address balances",
                scheduling::try_ordered(
                    self.config.max_in_flight,
                    self.config
                        .wallets
                        .iter()
                        .map(|wallet| self.address_balance(&wallet.address)),
                ),
            ),
            ("BTC reference price", self.reference_price()),
        )
        .await;
        let balances = balances?;
        let mut sources = Vec::new();
        for (wallet, balance) in self.config.wallets.iter().zip(balances) {
            let mut notices = Vec::new();
            let mut positions = Vec::new();
            if balance.confirmed != 0 || balance.pending != 0 {
                let amount = btc(balance.total);
                let ignored = self.filter.ignore.iter().any(|id| id == NATIVE_BTC);
                let price = quote.as_ref().ok().filter(|price| {
                    price.fresh(&self.config.prices, Timestamp::now().as_second() as u64)
                });
                let usd = if amount.is_zero() {
                    Some(Decimal::ZERO)
                } else {
                    price
                        .map(|price| {
                            amount
                                .checked_mul(price.usd)
                                .context("Bitcoin valuation overflow")
                        })
                        .transpose()?
                };
                if price.is_none() && !ignored && balance.total != 0 {
                    let cause = quote
                        .as_ref()
                        .err()
                        .map(|error| format!("{error:#}"))
                        .unwrap_or_else(|| "Reference quote expired during collection".into());
                    notices.push(format!(
                        "Bitcoin pricing unavailable: {cause}; BTC remains unpriced"
                    ));
                }
                positions.push(Position {
                    id: NATIVE_BTC.into(),
                    name: "BTC".into(),
                    mint: Some(NATIVE_BTC.into()),
                    amount: Some(amount),
                    accounts: vec![wallet.address.clone()],
                    components: Vec::new(),
                    reserved_amount: None,
                    valuation_error: None,
                    assets_usd: usd,
                    debt_usd: Some(Decimal::ZERO),
                    net_usd: usd,
                    price_usd: price.map(|price| price.usd),
                    price_slot: None,
                    price_source: price.map(|price| price.description()),
                    details: details(&balance),
                    ignored,
                    trust: Some(TokenTrust::Native),
                    ltv: None,
                    liquidation_ltv: None,
                });
            }
            sources.push(SourceSnapshot {
                chain: "bitcoin".into(),
                wallet: wallet.address.clone(),
                label: wallet.label.clone(),
                source: "Spot".into(),
                cursor,
                state_cursor: None,
                fetched_at: balance.observed,
                positions,
                notices,
                freshness: format!(
                    concat!(
                        "Esplora latest address-summary API · received {}. ",
                        "Includes confirmed BTC plus unconfirmed net changes. ",
                        "Pending transactions can be replaced or dropped. ",
                        "Addresses may observe different blocks/mempools; no common pinned state. ",
                        "Only configured addresses are covered; no HD wallet discovery or spendability calculation."
                    ),
                    balance.observed
                ),
            });
        }
        collection::check()?;
        Ok(sources)
    }

    async fn reference_price(&self) -> Result<crate::chains::reference_prices::Price> {
        let value = self
            .http
            .json(self.http.client.get(format!(
                "{}/prices/current/coingecko:bitcoin",
                self.config.prices.api_url.trim_end_matches('/')
            )))
            .await
            .context("Bitcoin USD reference price")?;
        crate::chains::reference_prices::parse_price(
            &value["coins"]["coingecko:bitcoin"],
            &self.config.prices,
            Timestamp::now().as_second() as u64,
        )
        .filter(|price| price.decimals.is_none_or(|decimals| decimals == 8))
        .context("Missing, invalid or stale Bitcoin USD quote")
    }
}

fn btc(satoshis: i128) -> Decimal {
    Decimal::from_i128_with_scale(satoshis, 8)
}

fn details(balance: &Balance) -> String {
    format!(
        "Confirmed: {} BTC · unconfirmed net change: {} BTC · total: {} BTC ({} satoshis). Unconfirmed incoming funds and outgoing spends count once in the net change; no transaction history or UTXO list is fetched.",
        btc(balance.confirmed),
        btc(balance.pending),
        btc(balance.total),
        balance.total
    )
}
