//! Periodic reads: shared prices overlap wallet pages, then only held pools
//! are fetched. No account balance or pool NAV is cached between refreshes.
use super::{
    Lighter,
    api::{Account, AssetDetails, AssetPrice},
    positions, staking,
};
use crate::model::SourceSnapshot;
use crate::scheduling::{Dag, try_ordered};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet};

impl Lighter {
    pub(super) async fn refresh_snapshot(&self, cursor: u64) -> Result<Vec<SourceSnapshot>> {
        crate::scheduling::collection::run_if_unscoped(self.collect_snapshot(cursor)).await?
    }

    async fn collect_snapshot(&self, cursor: u64) -> Result<Vec<SourceSnapshot>> {
        crate::scheduling::collection::stage("Reading accounts and pools");
        let mut dag = Dag::new();
        let prices = dag.task(
            "asset prices",
            self.get::<AssetDetails>("assetDetails", &[]),
        );
        let wallets = dag.task(
            "wallet account pages",
            try_ordered(
                self.config.max_in_flight,
                self.config
                    .wallets
                    .clone()
                    .into_iter()
                    .map(|wallet| async move { self.wallet_accounts(&wallet.address).await }),
            ),
        );
        let pools = dag.after(
            "held pool accounts",
            wallets.clone(),
            |wallets| async move {
                let mut pool_ids = BTreeSet::new();
                for account in wallets.iter().flatten().filter(|a| a.account_type <= 1) {
                    for share in &account.shares {
                        if share.shares_amount > 0 {
                            pool_ids.insert(share.public_pool_index);
                        }
                    }
                }
                ensure!(
                    pool_ids.len() <= 256,
                    "Lighter refresh exceeds 256 held pools"
                );
                let pools = try_ordered(
                    self.config.max_in_flight,
                    pool_ids
                        .into_iter()
                        .map(|id| async move { Ok((id, self.pool_account(id).await?)) }),
                )
                .await?;
                Ok(pools.into_iter().collect::<BTreeMap<u64, Account>>())
            },
        );
        let (result, times) =
            crate::scheduling::collection::ResponseTimes::collect(dag.run()).await;
        result?;
        let started = times.first().context("Lighter financial response times")?;
        crate::scheduling::collection::stage("Validating snapshot");
        let (prices, wallets, pools) = (prices.take()?, wallets.take()?, pools.take()?);
        let mut assets = BTreeMap::<u16, AssetPrice>::new();
        ensure!(
            prices.asset_details.len() <= 10000,
            "Lighter asset directory exceeds row limit"
        );
        for price in prices.asset_details {
            positions::validate_symbol(&price.symbol)?;
            ensure!(
                assets.insert(price.asset_id, price).is_none(),
                "Duplicate Lighter asset identity"
            );
        }
        // USDC is the settlement reference. Reject identity collisions instead
        // of silently pricing another asset as account equity.
        ensure!(
            assets.get(&3).is_some_and(|p| p.symbol == "USDC"),
            "Missing canonical Lighter USDC identity"
        );
        let fetched = Timestamp::now();
        let freshness = format!(
            "Lighter Core latest REST API · response interval {started} – {fetched}. Not historical or block-pinned. Cadence uses local time; USDC is the USD reference, spot quotes use Lighter asset index prices."
        );
        let mut sources = Vec::new();
        for (wallet, accounts) in self.config.wallets.iter().zip(wallets) {
            let mut spot = Vec::new();
            let mut margin = Vec::new();
            let mut shares = Vec::new();
            let mut stakes = Vec::new();
            for account in accounts.iter().filter(|a| a.account_type <= 1) {
                spot.extend(positions::spot(account, &assets, &self.filter)?);
                if let Some(position) = positions::margin(account)? {
                    margin.push(position);
                }
                shares.extend(positions::pools(account, &pools)?);
                stakes.extend(staking::positions(account, &pools, &assets, &self.filter)?);
                margin.extend(positions::unresolved(account));
            }
            // Pool subaccounts are not wholly owned by their L1 operator.
            // Only the user's explicitly reported shares contribute pool NAV.
            for (source, positions) in [
                ("Spot", spot),
                ("Perpetuals", margin),
                ("Public pools", shares),
                ("Staking", stakes),
            ] {
                sources.push(SourceSnapshot {
                    chain: "lighter".into(),
                    wallet: wallet.address.clone(),
                    label: wallet.label.clone(),
                    source: source.into(),
                    cursor,
                    state_cursor: None,
                    fetched_at: started,
                    positions,
                    notices: Vec::new(),
                    freshness: freshness.clone(),
                });
            }
        }
        Ok(sources)
    }
}
