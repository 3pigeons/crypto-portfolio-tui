//! Recurring refresh pipeline. Bootstrap and discovery overlap; prices overlap
//! the final bank read; Kamino's indexed API never gates on-chain pricing.
use super::{SOL_MINT, Solana};
use crate::{
    chains::solana::{
        jupiter::{Prices, Registry},
        nav,
    },
    model::SourceSnapshot,
    scheduling::{self, Dag},
    tracker::SourceResult,
};
use anyhow::{Context, Result};
use std::collections::BTreeSet;

impl Solana {
    pub async fn refresh_sources(&self, cursor: u64) -> Vec<SourceResult> {
        let (onchain, mut indexed) = scheduling::settle(
            ("on-chain portfolio", self.refresh_onchain(cursor)),
            ("indexed Kamino", self.refresh_kamino(cursor)),
        )
        .await;
        let sources = match onchain {
            Ok(sources) => sources,
            Err(error) => return vec![("solana/refresh".into(), Err(error))],
        };
        indexed.extend(sources.into_iter().map(|source| {
            (
                format!("solana/{}/{}", source.wallet, source.source),
                Ok(source),
            )
        }));
        indexed
    }

    async fn refresh_onchain(&self, cursor: u64) -> Result<Vec<SourceSnapshot>> {
        crate::scheduling::collection::stage("Discovering accounts");
        let mut dag = Dag::new();
        let bootstrap = dag.task("registry bootstrap", async { Ok(self.bootstrap().await) });
        let inventory = dag.task(
            "inventory discovery",
            self.discover_refresh_inventory(cursor),
        );
        let anticipated = dag.after(
            "price identities",
            (inventory.clone(), bootstrap.clone()),
            |(inventory, bootstrap)| async move {
                inventory.anticipated_price_mints(self, bootstrap.registry.as_deref())
            },
        );
        let snapshot = dag.after(
            "account batches",
            (inventory.clone(), anticipated.clone()),
            |(inventory, _)| async move {
                crate::scheduling::collection::stage("Reading account snapshot");
                self.account_snapshot(&inventory.keys, inventory.minimum_slot)
                    .await
            },
        );
        let prices = dag.after("Jupiter prices", anticipated.clone(), |mints| async move {
            self.jupiter.prices(&mints).await
        });
        dag.run()
            .await
            .context("Solana snapshot / price pipeline")?;
        let (bootstrap, inventory, snapshot, anticipated, mut prices) = (
            bootstrap.take()?,
            inventory.take()?,
            snapshot.take()?,
            anticipated.take()?,
            prices.take()?,
        );
        crate::scheduling::collection::stage("Validating snapshot");
        let mut read = inventory.parse_snapshot(self, &snapshot, bootstrap.registry.as_deref())?;
        // New/changed mints at S cannot be silently omitted. Only request mints
        // not already attempted: an absent quote is not permission to invent $0.
        let needed = price_mints(&read);
        let missing = needed.difference(&anticipated).cloned().collect();
        prices.extend(
            self.jupiter
                .prices(&missing)
                .await
                .context("Solana final price reconciliation")?,
        );
        let current_slot = if needed.is_empty() {
            cursor
        } else {
            self.slot().await?
        };
        self.value_refresh(
            &mut read,
            &mut prices,
            current_slot,
            bootstrap.registry_error.as_deref(),
        );
        Ok(read.sources)
    }

    fn value_refresh(
        &self,
        read: &mut nav::OnchainRead,
        prices: &mut Prices,
        current_slot: u64,
        registry_error: Option<&str>,
    ) {
        nav::apply(
            &read.rates,
            prices,
            current_slot,
            self.config.jupiter.max_price_age_slots,
        );
        for source in &mut read.sources {
            for position in &mut source.positions {
                let mints = position
                    .mint
                    .iter()
                    .chain(position.components.iter().map(|c| &c.mint));
                for mint in mints {
                    if !prices.get(mint).is_some_and(|p| {
                        p.fresh(current_slot, self.config.jupiter.max_price_age_slots)
                    }) && let Some(error) = read.errors.get(mint)
                    {
                        position.details.push_str(&format!("\n{mint}: {error}"));
                    }
                }
            }
            if let Some(error) = registry_error {
                source.notices.push(error.into());
            }
            if source.source == "Wallet" {
                self.value_wallet(source, prices, current_slot);
            } else {
                self.value_components(source, prices, current_slot);
            }
        }
    }

    async fn refresh_kamino(&self, cursor: u64) -> Vec<SourceResult> {
        if !self.config.kamino {
            return Vec::new();
        }
        crate::scheduling::unordered(
            4,
            (self.config.wallets.clone())
                .into_iter()
                .map(|wallet| async move {
                    (
                        format!("solana/{}/Kamino", wallet.address),
                        self.kamino(&wallet, cursor).await,
                    )
                }),
        )
        .await
    }

    /// Direct reader retained for integrations that supply their own registry.
    pub async fn onchain_sources(
        &self,
        minimum_slot: u64,
        registry: Option<&Registry>,
    ) -> Result<nav::OnchainRead> {
        let inventory = self.discover_refresh_inventory(minimum_slot).await?;
        let snapshot = self
            .account_snapshot(&inventory.keys, inventory.minimum_slot)
            .await?;
        inventory.parse_snapshot(self, &snapshot, registry)
    }
}

fn price_mints(read: &nav::OnchainRead) -> BTreeSet<String> {
    let mut mints = BTreeSet::new();
    for position in read
        .sources
        .iter()
        .flat_map(|s| &s.positions)
        .filter(|p| p.accepted())
    {
        mints.extend(position.mint.iter().cloned());
        mints.extend(
            position
                .components
                .iter()
                .filter(|c| c.trust.accepted() || c.kind == "debt")
                .map(|c| c.mint.clone()),
        );
    }
    if !read.rates.is_empty() {
        mints.insert(SOL_MINT.into());
    }
    mints
}
