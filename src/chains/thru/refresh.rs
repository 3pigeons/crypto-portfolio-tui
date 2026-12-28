//! Recurring common-slot account batches, ownership validation, mint decoding
//! and atomic publication. Test balances deliberately have no price path.
use super::{
    Thru,
    accounts::{Mint, Snapshot},
    addresses,
};
use crate::model::{Position, SourceSnapshot, TokenTrust};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Holding {
    raw: u128,
    accounts: Vec<String>,
    frozen: bool,
    explicitly_tracked: bool,
}
fn amount(raw: u128, decimals: u8) -> Result<Decimal> {
    ensure!(
        decimals <= 28,
        "Thru mint precision exceeds decimal display limits"
    );
    Decimal::try_from_i128_with_scale(i128::try_from(raw)?, u32::from(decimals))
        .context("Thru amount exceeds decimal display limits")
}
fn position(
    id: String,
    name: String,
    value: Result<Decimal>,
    accounts: Vec<String>,
    trust: TokenTrust,
    ignored: bool,
    details: String,
) -> Position {
    let error = value.as_ref().err().map(|error| format!("{error:#}"));
    Position {
        id: id.clone(),
        name,
        mint: Some(id),
        amount: value.ok(),
        accounts,
        components: Vec::new(),
        reserved_amount: None,
        valuation_error: error,
        assets_usd: None,
        debt_usd: Some(Decimal::ZERO),
        net_usd: None,
        price_usd: None,
        price_slot: None,
        price_source: None,
        details,
        ignored,
        trust: Some(trust),
        ltv: None,
        liquidation_ltv: None,
    }
}
impl Thru {
    pub(super) async fn refresh_snapshot(&self, slot: u64) -> Result<Vec<SourceSnapshot>> {
        self.ensure_network().await?;
        let registry = self.token_registry().await;
        ensure!(
            registry.mints.len() <= self.config.tokens.max_mints,
            "Configured Thru mint inventory exceeds max_mints"
        );
        let plan = self.protocol_plan().await;
        let before = self.block(slot).await?;
        let mut addresses: BTreeSet<_> = self
            .config
            .wallets
            .iter()
            .map(|w| w.address.clone())
            .collect();
        let owners = self
            .config
            .wallets
            .iter()
            .enumerate()
            .map(|(i, w)| Ok((addresses::decode(&w.address)?, i)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        let mut derived = BTreeMap::new();
        for (owner, index) in &owners {
            for mint in &registry.mints {
                let account =
                    addresses::encode(&addresses::token_account(owner, &addresses::decode(mint)?));
                ensure!(
                    derived
                        .insert(account.clone(), (*index, mint.clone()))
                        .is_none(),
                    "Duplicate Thru derived token account"
                );
                addresses.insert(account);
            }
        }
        addresses.extend(self.config.tokens.accounts.iter().cloned());
        let initial_protocol_keys = plan.initial_keys();
        addresses.extend(initial_protocol_keys.iter().cloned());
        let mut snapshot = Snapshot::new(slot);
        snapshot.large(initial_protocol_keys);
        snapshot.prefetch(self, &mut addresses, &registry.mints);
        snapshot.load(self, &addresses).await?;
        let accounts = &snapshot.accounts;
        let token_candidates: BTreeSet<_> = derived
            .keys()
            .chain(self.config.tokens.accounts.iter())
            .cloned()
            .collect();
        let mut holdings = BTreeMap::<(usize, String), Holding>::new();
        for address in token_candidates {
            let Some(account) = accounts.get(&address) else {
                continue;
            };
            if account.deleted() {
                continue;
            }
            let token = account.token()?;
            // Closing an account zeroes its body, rather than necessarily
            // deleting the account resource itself.
            if token.mint == [0; 32] && token.owner == [0; 32] && token.amount == 0 && !token.frozen
            {
                continue;
            }
            let mint = addresses::encode(&token.mint);
            if let Some((index, expected)) = derived.get(&address) {
                ensure!(
                    owners.get(&token.owner) == Some(index) && expected == &mint,
                    "Thru derived token account wallet/mint mismatch"
                );
            }
            let Some(index) = owners.get(&token.owner) else {
                continue;
            };
            if token.amount == 0 {
                continue;
            }
            let holding = holdings.entry((*index, mint)).or_default();
            holding.raw = holding
                .raw
                .checked_add(u128::from(token.amount))
                .context("Thru token balance overflow")?;
            holding.accounts.push(address.clone());
            holding.frozen |= token.frozen;
            holding.explicitly_tracked |= self.config.tokens.accounts.contains(&address);
        }
        let wallet_mints = holdings
            .keys()
            .map(|(_, mint)| mint.clone())
            .collect::<BTreeSet<_>>();
        let protocols = self
            .collect_protocols(plan, &mut snapshot, &wallet_mints)
            .await?;
        let mut mints = wallet_mints;
        mints.extend(protocols.mints());
        snapshot.load(self, &mints).await?;
        let accounts = &snapshot.accounts;
        let metadata = mints
            .iter()
            .map(|mint| {
                Ok((
                    mint.clone(),
                    accounts
                        .get(mint)
                        .context("Held Thru token has no mint at the snapshot slot")?
                        .mint()?,
                ))
            })
            .collect::<Result<BTreeMap<String, Mint>>>()?;
        let hash = before.block_hash.as_ref().unwrap();
        let hash_label = hash
            .value
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let freshness = format!(
            "Thru betanet · chain ID 2 · requested slot {slot} · block hash {hash_label} · account version slots may be older when unchanged · betanet balances intentionally unpriced"
        );
        let mut sources = self
            .config
            .wallets
            .iter()
            .map(|wallet| SourceSnapshot {
                chain: "thru".into(),
                wallet: wallet.address.clone(),
                label: wallet.label.clone(),
                source: "Wallet".into(),
                cursor: slot,
                state_cursor: Some(slot),
                fetched_at: Timestamp::now(),
                positions: Vec::new(),
                notices: registry
                    .notices
                    .iter()
                    .chain(&protocols.notices)
                    .cloned()
                    .collect(),
                freshness: freshness.clone(),
            })
            .collect::<Vec<_>>();
        for (index, wallet) in self.config.wallets.iter().enumerate() {
            let Some(account) = accounts.get(&wallet.address) else {
                continue;
            };
            if account.deleted() || account.balance == 0 {
                continue;
            }
            let details = format!(
                "{freshness}\n\
                 Native THRU · raw balance {} · decimals 8\n\
                 Betanet test asset; no USD quote is requested or included in net worth.\n\
                 Token discovery follows canonical seed-zero accounts for startup mint \
                 identities and configured custom-seed accounts.",
                account.balance
            );
            sources[index].positions.push(position(
                addresses::NATIVE_THRU.into(),
                "THRU".into(),
                amount(u128::from(account.balance), 8),
                vec![wallet.address.clone()],
                TokenTrust::Native,
                self.filter
                    .ignore
                    .iter()
                    .any(|a| a == addresses::NATIVE_THRU),
                details,
            ));
        }
        for ((index, mint), holding) in holdings {
            if protocols.receipts.contains(&mint) {
                continue;
            }
            let meta = &metadata[&mint];
            let trust = if holding.explicitly_tracked
                || self.config.tokens.extra.contains(&mint)
                || self.filter.allow.contains(&mint)
            {
                TokenTrust::UserAllowed
            } else if mint == addresses::WTHRU_MINT {
                TokenTrust::Verified
            } else {
                TokenTrust::Unverified
            };
            let symbol = if meta.symbol.is_empty() {
                format!("{}…{}", &mint[..8], &mint[42..])
            } else {
                meta.symbol.clone()
            };
            let details = format!(
                "{freshness}\nMint {mint} · canonical Token Program {} · exact raw balance {} · decimals {}\n{} contributing token accounts · frozen balance present: {}\nTicker is on-chain display metadata, not token verification. Betanet test assets have no USD valuation.\nWallet tokens cover seed-zero accounts for startup mint identities and configured custom-seed accounts. Supported DeFi positions appear in separate sources.",
                addresses::TOKEN_PROGRAM,
                holding.raw,
                meta.decimals,
                holding.accounts.len(),
                holding.frozen
            );
            let mut account_list = holding.accounts;
            account_list.push(mint.clone());
            sources[index].positions.push(position(
                mint.clone(),
                symbol,
                amount(holding.raw, meta.decimals),
                account_list,
                trust,
                self.filter.ignore.contains(&mint),
                details,
            ));
        }
        sources.extend(
            protocols.sources(
                self,
                &metadata,
                slot,
                &freshness,
                sources
                    .first()
                    .map(|source| source.fetched_at)
                    .unwrap_or_else(Timestamp::now),
            )?,
        );
        let after = self.block(slot).await?;
        ensure!(
            before.block_hash == after.block_hash && before.block_time == after.block_time,
            "Thru canonical block changed during refresh"
        );
        Ok(sources)
    }
}
