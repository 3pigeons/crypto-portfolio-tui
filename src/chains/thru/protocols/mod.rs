//! Betanet CLOB and AMM claims, read at the same slot as wallet balances.
mod amm;
mod clob;
pub(super) mod discovery;
mod layout;

use super::{
    Thru,
    accounts::{Mint, Snapshot},
    addresses,
};
use crate::model::{AssetComponent, Position, SourceSnapshot, TokenTrust};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use num_bigint::BigInt;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Clob,
    Amm,
}
impl Kind {
    const ALL: [Self; 2] = [Self::Clob, Self::Amm];
    fn name(self) -> &'static str {
        match self {
            Self::Clob => "Thru CLOB",
            Self::Amm => "Thru AMM",
        }
    }
    fn program(self) -> &'static str {
        match self {
            Self::Clob => addresses::CLOB_PROGRAM,
            Self::Amm => addresses::AMM_PROGRAM,
        }
    }
    fn enabled(self, thru: &Thru) -> bool {
        match self {
            Self::Clob => thru.config.protocols.clob,
            Self::Amm => thru.config.protocols.amm,
        }
    }
    fn catalog_filter(self) -> &'static str {
        match self {
            Self::Clob => {
                "account.meta.data_size >= uint(320) && account.meta.data_size % uint(64) == uint(0)"
            }
            Self::Amm => {
                "(account.meta.data_size == uint(203) || account.meta.data_size == uint(204))"
            }
        }
    }
}

pub(super) struct Claim {
    mint: String,
    raw: BigInt,
    kind: &'static str,
}
pub(super) struct Draft {
    kind: Kind,
    wallet: String,
    id: String,
    name: String,
    denomination: String,
    raw: Option<BigInt>,
    claims: Vec<Claim>,
    accounts: Vec<String>,
    details: String,
    error: Option<String>,
}
#[derive(Default)]
pub(super) struct Collected {
    pub drafts: Vec<Draft>,
    /// Successfully identified LP receipts move out of Wallet exactly once.
    pub receipts: BTreeSet<String>,
    pub notices: Vec<String>,
}
impl Collected {
    pub fn mints(&self) -> BTreeSet<String> {
        self.drafts
            .iter()
            .flat_map(|draft| {
                std::iter::once(draft.denomination.clone())
                    .chain(draft.claims.iter().map(|claim| claim.mint.clone()))
            })
            .collect()
    }
    pub fn sources(
        self,
        thru: &Thru,
        metadata: &BTreeMap<String, Mint>,
        slot: u64,
        freshness: &str,
        fetched_at: Timestamp,
    ) -> Result<Vec<SourceSnapshot>> {
        let mut sources = BTreeMap::new();
        for draft in self.drafts {
            let meta = metadata
                .get(&draft.denomination)
                .context("Missing Thru protocol denomination metadata")?;
            let trust = trust(thru, &draft.denomination);
            let mut error = draft.error;
            let value = draft
                .raw
                .as_ref()
                .map(|raw| decimal(raw, meta.decimals))
                .transpose();
            if let Err(failure) = &value {
                error = Some(format!("{failure:#}"));
            }
            let mut components = Vec::new();
            for claim in draft.claims {
                let meta = metadata
                    .get(&claim.mint)
                    .context("Missing Thru protocol component metadata")?;
                match decimal(&claim.raw, meta.decimals) {
                    Ok(amount) => components.push(AssetComponent {
                        mint: claim.mint.clone(),
                        symbol: meta.symbol.clone(),
                        amount,
                        kind: claim.kind.into(),
                        trust: trust_for_component(thru, &claim.mint),
                        price_usd: None,
                        price_slot: None,
                        price_source: None,
                        value_usd: None,
                    }),
                    Err(failure) => error = Some(format!("{failure:#}")),
                }
            }
            let ignored = thru.filter.ignore.contains(&draft.denomination);
            let position = Position {
                id: draft.id,
                name: draft.name,
                mint: Some(draft.denomination),
                amount: value.ok().flatten(),
                accounts: draft.accounts,
                components,
                reserved_amount: None,
                valuation_error: error,
                assets_usd: None,
                debt_usd: None,
                net_usd: None,
                price_usd: None,
                price_slot: None,
                price_source: None,
                details: format!("{freshness}\n{}", draft.details),
                ignored,
                trust: Some(trust),
                ltv: None,
                liquidation_ltv: None,
            };
            let wallet = thru
                .config
                .wallets
                .iter()
                .find(|wallet| wallet.address == draft.wallet)
                .context("Unknown Thru protocol wallet")?;
            let source = sources
                .entry((draft.wallet.clone(), draft.kind))
                .or_insert_with(|| SourceSnapshot {
                    chain: "thru".into(),
                    wallet: draft.wallet,
                    label: wallet.label.clone(),
                    source: draft.kind.name().into(),
                    cursor: slot,
                    state_cursor: Some(slot),
                    fetched_at,
                    positions: Vec::new(),
                    notices: Vec::new(),
                    freshness: freshness.into(),
                });
            source.positions.push(position);
        }
        Ok(sources.into_values().collect())
    }
}
fn trust(thru: &Thru, mint: &str) -> TokenTrust {
    if thru.filter.allow.contains(&mint.to_owned())
        || thru.config.tokens.extra.contains(&mint.to_owned())
    {
        TokenTrust::UserAllowed
    } else if mint == addresses::WTHRU_MINT {
        TokenTrust::Verified
    } else {
        TokenTrust::Unverified
    }
}
fn trust_for_component(thru: &Thru, mint: &str) -> TokenTrust {
    trust(thru, mint)
}
fn decimal(raw: &BigInt, decimals: u8) -> Result<Decimal> {
    ensure!(
        decimals <= 28,
        "Thru protocol mint precision exceeds decimal display limits"
    );
    Decimal::try_from_i128_with_scale(
        raw.to_string()
            .parse()
            .context("Thru protocol amount exceeds decimal display limits")?,
        u32::from(decimals),
    )
    .context("Thru protocol amount exceeds decimal display limits")
}

pub(super) struct Plan {
    registry: discovery::Registry,
    configured: discovery::Registry,
    notices: Vec<String>,
}
impl Plan {
    pub fn initial_keys(&self) -> BTreeSet<String> {
        self.registry
            .iter()
            .flat_map(|(kind, keys)| {
                keys.iter()
                    .cloned()
                    .chain((!keys.is_empty()).then(|| kind.program().to_owned()))
            })
            .collect()
    }
}

impl Thru {
    pub(super) async fn protocol_plan(&self) -> Plan {
        let mut notices = Vec::new();
        let configured = self.configured_protocol_identities();
        let registry = match self.protocol_identities().await {
            Ok(registry) => registry,
            Err(error) => {
                notices.push(format!("Thru DeFi discovery incomplete: {error:#}; checking bundled/configured markets only; automatic discovery will retry"));
                &configured
            }
        };
        if registry.values().all(BTreeSet::is_empty) {
            let settings = &self.config.protocols;
            if !settings.discover_markets && (settings.clob || settings.amm) {
                notices.push("Thru DeFi coverage incomplete: no markets configured; automatic market discovery is disabled".into());
            }
            return Plan {
                registry: registry.clone(),
                configured,
                notices,
            };
        }
        if !self.config.protocols.discover_markets {
            notices.push("Thru DeFi coverage incomplete: bundled/configured markets only; automatic market discovery is disabled".into());
        }
        Plan {
            registry: registry.clone(),
            configured,
            notices,
        }
    }
    pub(super) async fn collect_protocols(
        &self,
        plan: Plan,
        snapshot: &mut Snapshot,
        wallet_mints: &BTreeSet<String>,
    ) -> Result<Collected> {
        let Plan {
            registry,
            configured,
            notices,
        } = plan;
        let registry = &registry;
        let mut dependencies = BTreeSet::new();
        let mut markets = Vec::new();
        for (kind, keys) in registry {
            if !keys.is_empty() {
                dependencies.insert(kind.program().to_owned());
            }
            for key in keys {
                // A candidate removed since discovery has no current claims.
                let account = snapshot
                    .accounts
                    .get(key)
                    .context("Missing discovered Thru protocol account at snapshot slot")?;
                if account.deleted() {
                    continue;
                }
                let data = layout::owned(&snapshot.accounts, key, kind.program())?;
                let market = match kind {
                    // Market V1 uses the same seat arena offsets as the legacy tag.
                    Kind::Clob if matches!(data.first(), Some(0x02 | 0x77)) => {
                        Some(Market::Clob(clob::Market::parse(key, data, self)?))
                    }
                    Kind::Amm => Some(Market::Amm(amm::Pool::parse(key, data, self)?)),
                    Kind::Clob => {
                        ensure!(
                            !configured.get(kind).is_some_and(|keys| keys.contains(key)),
                            "Configured Thru protocol account has an unsupported layout"
                        );
                        None
                    }
                };
                if let Some(market) = market {
                    market.dependencies(&mut dependencies);
                    markets.push(market);
                }
            }
        }
        snapshot.large(markets.iter().flat_map(Market::large_dependencies));
        dependencies.extend(wallet_mints.iter().cloned());
        snapshot.load(self, &dependencies).await?;
        let accounts = &snapshot.accounts;
        for (kind, keys) in registry {
            if !keys.is_empty() {
                accounts
                    .get(kind.program())
                    .context("Missing Thru protocol program")?
                    .validate_program()?;
            }
        }
        let mut result = Collected {
            notices,
            ..Collected::default()
        };
        for market in markets {
            match market {
                Market::Clob(market) => market
                    .collect(accounts, &mut result)
                    .context("Thru CLOB positions")?,
                Market::Amm(pool) => pool
                    .collect(self, accounts, &mut result)
                    .context("Thru AMM positions")?,
            }
        }
        Ok(result)
    }
}
enum Market {
    Clob(clob::Market),
    Amm(amm::Pool),
}
impl Market {
    fn dependencies(&self, out: &mut BTreeSet<String>) {
        match self {
            Self::Clob(market) => market.dependencies(out),
            Self::Amm(pool) => pool.dependencies(out),
        }
    }
    fn large_dependencies(&self) -> Vec<String> {
        match self {
            Self::Clob(market) => market.large_dependencies(),
            _ => Vec::new(),
        }
    }
}
