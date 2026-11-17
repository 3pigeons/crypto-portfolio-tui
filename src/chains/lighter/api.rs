//! Read-only REST transport and the response fields used by this adapter.
use super::Lighter;
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Deserialize)]
struct AccountsPage {
    total: usize,
    accounts: Vec<Account>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Account {
    pub code: i64,
    pub account_type: u8,
    pub account_trading_mode: u8,
    pub index: u64,
    pub account_index: u64,
    pub l1_address: String,
    pub collateral: Decimal,
    pub total_asset_value: Decimal,
    pub available_balance: Decimal,
    pub transaction_time: u64,
    pub positions: Vec<Perp>,
    pub assets: Vec<AssetBalance>,
    pub shares: Vec<PoolShare>,
    pub pool_info: Option<PoolInfo>,
    #[serde(default)]
    pub pending_unlocks: Vec<PendingUnlock>,
    #[serde(default)]
    pub bo_positions: Vec<Value>,
}

#[derive(Deserialize)]
pub(super) struct PendingUnlock {
    pub unlock_timestamp: u64,
    pub asset_index: u16,
    pub amount: Decimal,
}

#[derive(Deserialize)]
pub(super) struct AssetBalance {
    pub symbol: String,
    pub asset_id: u16,
    pub balance: Decimal,
    pub locked_balance: Decimal,
    pub margin_balance: Decimal,
    pub margin_mode: String,
}

#[derive(Deserialize)]
pub(super) struct Perp {
    pub market_id: u32,
    pub symbol: String,
    pub sign: i8,
    pub position: Decimal,
    pub avg_entry_price: Decimal,
    pub position_value: Decimal,
    pub unrealized_pnl: Decimal,
    pub liquidation_price: Decimal,
    pub margin_mode: u8,
    pub allocated_margin: Decimal,
}

#[derive(Deserialize)]
pub(super) struct PoolShare {
    pub public_pool_index: u64,
    pub shares_amount: u64,
}

#[derive(Deserialize)]
pub(super) struct PoolInfo {
    pub total_shares: u64,
    pub operator_fee: Decimal,
}

#[derive(Deserialize)]
pub(super) struct AssetDetails {
    pub asset_details: Vec<AssetPrice>,
}
#[derive(Deserialize)]
pub(super) struct AssetPrice {
    pub asset_id: u16,
    pub symbol: String,
    pub index_price: Option<Decimal>,
}

impl Lighter {
    pub(super) async fn get<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        params: &[(&str, String)],
    ) -> Result<T> {
        let _permit = self.requests.acquire().await;
        let value = self
            .http
            .json(
                self.http
                    .client
                    .get(format!(
                        "{}/api/v1/{endpoint}",
                        self.config.api_url.trim_end_matches('/')
                    ))
                    .query(params),
            )
            .await
            .with_context(|| format!("Lighter {endpoint}"))?;
        // Never include provider messages or credential-bearing URLs in errors.
        ensure!(
            value["code"] == 200,
            "Lighter {endpoint} returned an API error"
        );
        serde_json::from_value(value)
            .with_context(|| format!("Invalid Lighter {endpoint} response"))
    }

    pub(super) async fn wallet_accounts(&self, wallet: &str) -> Result<Vec<Account>> {
        let mut accounts = Vec::new();
        let mut ids = BTreeSet::new();
        let mut cursors = BTreeSet::new();
        let mut cursor: Option<String> = None;
        let mut total = None;
        for _ in 0..32 {
            let mut params = vec![
                ("by", "l1_address".into()),
                ("value", wallet.into()),
                ("active_only", "true".into()),
            ];
            if let Some(cursor) = &cursor {
                params.push(("cursor", cursor.clone()));
            }
            let page: AccountsPage = self.get("account", &params).await?;
            ensure!(
                page.total <= self.config.max_accounts_per_wallet,
                "Lighter wallet exceeds max_accounts_per_wallet"
            );
            ensure!(
                total.is_none_or(|n| n == page.total),
                "Lighter account directory changed during pagination"
            );
            total = Some(page.total);
            for account in page.accounts {
                account.validate()?;
                ensure!(
                    account.l1_address.eq_ignore_ascii_case(wallet),
                    "Lighter returned an account for another wallet"
                );
                ensure!(ids.insert(account.index), "Duplicate Lighter account");
                accounts.push(account);
            }
            ensure!(
                accounts.len() <= page.total,
                "Lighter account count exceeds reported total"
            );
            match page.next_cursor.filter(|s| !s.is_empty()) {
                None => {
                    ensure!(
                        accounts.len() == page.total,
                        "Incomplete Lighter account directory"
                    );
                    return Ok(accounts);
                }
                Some(next) => {
                    ensure!(
                        next.len() <= 4096 && cursors.insert(next.clone()),
                        "Repeated or invalid Lighter account cursor"
                    );
                    cursor = Some(next);
                }
            }
        }
        anyhow::bail!("Lighter account directory exceeded 32 pages")
    }

    pub(super) async fn pool_account(&self, index: u64) -> Result<Account> {
        let page: AccountsPage = self
            .get(
                "account",
                &[
                    ("by", "index".into()),
                    ("value", index.to_string()),
                    ("active_only", "true".into()),
                ],
            )
            .await?;
        ensure!(
            page.total == 1
                && page.accounts.len() == 1
                && page.next_cursor.is_none_or(|s| s.is_empty()),
            "Incomplete Lighter pool account"
        );
        let account = page.accounts.into_iter().next().unwrap();
        account.validate()?;
        ensure!(
            account.index == index && matches!(account.account_type, 2..=4),
            "Lighter returned a different pool account"
        );
        ensure!(
            account.pool_info.is_some(),
            "Missing Lighter pool share supply"
        );
        Ok(account)
    }
}

impl Account {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.code == 0 || self.code == 200,
            "Lighter account returned an API error"
        );
        ensure!(
            self.index == self.account_index,
            "Inconsistent Lighter account identity"
        );
        ensure!(
            self.account_type <= 4 && self.account_trading_mode <= 1,
            "Unsupported Lighter account type or trading mode"
        );
        ensure!(
            crate::config::valid_ethereum_address(&self.l1_address),
            "Invalid Lighter owner address"
        );
        ensure!(
            self.positions.len() <= 10000
                && self.assets.len() <= 10000
                && self.shares.len() <= 1000
                && self.pending_unlocks.len() <= 1000
                && self.bo_positions.len() <= 10000,
            "Lighter account exceeds row limits"
        );
        ensure!(
            self.pending_unlocks
                .iter()
                .all(|p| p.amount >= Decimal::ZERO),
            "Negative Lighter pending unlock amount"
        );
        Ok(())
    }
}
