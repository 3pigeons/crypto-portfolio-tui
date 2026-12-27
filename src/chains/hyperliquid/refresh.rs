//! Periodic wallet reads and normalization. A refresh publishes once after all
//! enabled reads succeed; API quantities never claim an exact Core block.
use super::{HYPE, Hyperliquid, bootstrap::Dex, markets::Markets};
use crate::{
    config::valid_ethereum_address,
    model::{AssetComponent, Position, SourceSnapshot, TokenTrust, decimal},
};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

struct WalletRead {
    values: BTreeMap<&'static str, Value>,
    perps: Vec<(Dex, crate::http::Received)>,
    borrow_lend: Option<Value>,
}

enum Field {
    Root(&'static str),
    Perp(Dex),
    BorrowLend,
}
type FinancialReads = (Vec<Value>, Vec<(usize, Field)>, Vec<WalletRead>);

impl Hyperliquid {
    pub(super) async fn refresh_snapshot(&self, cursor: u64) -> Result<Vec<SourceSnapshot>> {
        crate::scheduling::collection::run_if_unscoped(self.collect_snapshot(cursor)).await?
    }

    async fn collect_snapshot(&self, cursor: u64) -> Result<Vec<SourceSnapshot>> {
        self.ensure_mainnet().await?;
        crate::scheduling::collection::stage("Reading account state");
        let identities = async {
            let jobs = self
                .config
                .wallets
                .clone()
                .into_iter()
                .map(|wallet| async move {
                    crate::scheduling::parallel(
                        (
                            "account mode",
                            self.info(json!({"type":"userAbstraction","user":wallet.address})),
                        ),
                        (
                            "account role",
                            self.info(json!({"type":"userRole","user":wallet.address})),
                        ),
                    )
                    .await
                })
                .collect::<Vec<_>>();
            crate::scheduling::try_ordered(4, jobs).await
        };
        // Directory/mode/role reads are identities. Resolve them before the
        // financial group, so queueing and metadata cannot age its balances.
        let (dexes, identities) = crate::scheduling::parallel(
            ("perp venues", self.bootstrap_perp_dexes()),
            ("wallet identities", identities),
        )
        .await?;
        let (bodies, routes, mut wallets) = self.financial_reads(dexes, identities);
        let read = async move {
            let replies = self.info_group(bodies).await?;
            let mut replies = replies.into_iter();
            let markets = replies
                .next()
                .context("Missing HyperCore spot marks")?
                .value;
            for ((wallet, field), value) in routes.into_iter().zip(replies) {
                match field {
                    Field::Root(kind) => {
                        wallets[wallet].values.insert(kind, value.value);
                    }
                    Field::Perp(dex) => wallets[wallet].perps.push((dex, value)),
                    Field::BorrowLend => wallets[wallet].borrow_lend = Some(value.value),
                }
            }
            let modes = self
                .config
                .wallets
                .iter()
                .zip(&wallets)
                .map(|(wallet, read)| {
                    (
                        wallet.address.clone(),
                        read.values["userAbstraction"].clone(),
                    )
                })
                .collect::<Vec<_>>();
            let verifications=modes.into_iter().map(|(user,expected)| async move {
                let mode=self.info(json!({"type":"userAbstraction","user":user})).await?;
                ensure!(mode==expected,"HyperCore account mode changed during refresh; retaining the previous snapshot");
                Ok(())
            }).collect::<Vec<_>>();
            crate::scheduling::try_ordered(self.config.max_in_flight, verifications).await?;
            Ok::<_, anyhow::Error>((markets, wallets))
        };
        let (result, times) = crate::scheduling::collection::ResponseTimes::collect(read).await;
        let (markets, wallets) = result?;
        let started = times
            .first()
            .context("HyperCore financial response times")?;
        crate::scheduling::collection::stage("Validating snapshot");
        let markets = Markets::parse(&markets)?;
        let fetched = Timestamp::now();
        let mut sources = Vec::new();
        for (wallet, read) in self.config.wallets.iter().zip(wallets) {
            let mode = read.values["userAbstraction"]
                .as_str()
                .context("Invalid HyperCore account mode")?;
            ensure!(
                [
                    "default",
                    "disabled",
                    "dexAbstraction",
                    "unifiedAccount",
                    "portfolioMargin"
                ]
                .contains(&mode),
                "Unknown HyperCore account mode"
            );
            ensure!(
                mode != "dexAbstraction",
                "Legacy HyperCore DEX-abstraction equity is not supported; retaining the previous snapshot"
            );
            if let Some(enabled) =
                read.values["spotClearinghouseState"]["portfolioMarginEnabled"].as_bool()
            {
                ensure!(
                    !enabled || mode == "portfolioMargin",
                    "HyperCore account mode changed during refresh"
                );
            }
            let role = read.values["userRole"]["role"]
                .as_str()
                .context("Invalid HyperCore account role")?;
            ensure!(
                ["user", "subAccount", "vault", "missing"].contains(&role),
                "Use the HyperCore main/subaccount address, not an API agent wallet"
            );
            let freshness = format!(
                "HyperCore latest Info API · trigger Core block {cursor} · response interval {started} – {fetched} · mode {mode} · role {role}. API reads are not historical or block-pinned. USDC is the USD reference unit; other tokens use current HyperCore spot marks."
            );
            let source = |name: &str, positions: Vec<Position>| SourceSnapshot {
                chain: "hyperliquid".into(),
                wallet: wallet.address.clone(),
                label: wallet.label.clone(),
                source: name.into(),
                cursor,
                state_cursor: None,
                fetched_at: started,
                positions,
                notices: Vec::new(),
                freshness: freshness.clone(),
            };
            sources.push(source(
                "Spot",
                self.spot_positions(&read.values["spotClearinghouseState"], &markets)?,
            ));
            if self.config.perpetuals {
                let mut positions = Vec::new();
                for (dex, value) in &read.perps {
                    if let Some(position) = self.perp_position(dex, value, &markets, mode)? {
                        positions.push(position);
                    }
                }
                sources.push(source("Perpetuals", positions));
            }
            if self.config.vaults {
                sources.push(source(
                    "Vaults",
                    vault_positions(&read.values["userVaultEquities"])?,
                ));
            }
            if self.config.staking {
                sources.push(source(
                    "Staking",
                    staking_positions(&read.values["delegatorSummary"], &markets)?,
                ));
            }
            if let Some(value) = &read.borrow_lend {
                sources.push(source(
                    "Borrow/Lend",
                    borrow_lend_coverage(value, &markets)?,
                ));
            }
        }
        Ok(sources)
    }

    fn financial_reads(&self, dexes: &[Dex], identities: Vec<(Value, Value)>) -> FinancialReads {
        let mut bodies = vec![json!({"type":"spotMetaAndAssetCtxs"})];
        let mut routes = Vec::new();
        let mut wallets = Vec::new();
        for (index, (wallet, (mode, role))) in
            self.config.wallets.iter().zip(identities).enumerate()
        {
            let mut push = |kind: &'static str, field: Field, dex: Option<&str>| {
                let mut body = json!({"type":kind,"user":wallet.address});
                if let Some(dex) = dex {
                    body["dex"] = json!(dex);
                }
                bodies.push(body);
                routes.push((index, field));
            };
            if mode == "portfolioMargin" {
                push("borrowLendUserState", Field::BorrowLend, None);
            }
            push(
                "spotClearinghouseState",
                Field::Root("spotClearinghouseState"),
                None,
            );
            if self.config.vaults {
                push("userVaultEquities", Field::Root("userVaultEquities"), None);
            }
            if self.config.staking {
                push("delegatorSummary", Field::Root("delegatorSummary"), None);
            }
            for dex in dexes {
                push(
                    "clearinghouseState",
                    Field::Perp(dex.clone()),
                    Some(&dex.name),
                );
            }
            wallets.push(WalletRead {
                values: BTreeMap::from([("userAbstraction", mode), ("userRole", role)]),
                perps: Vec::new(),
                borrow_lend: None,
            });
        }
        (bodies, routes, wallets)
    }

    fn spot_positions(&self, value: &Value, markets: &Markets) -> Result<Vec<Position>> {
        let rows = bounded_rows(&value["balances"], "spot balances")?;
        let mut positions = Vec::new();
        let mut seen = BTreeSet::new();
        for row in rows {
            let amount = decimal(&row["total"])?;
            let hold = decimal(&row["hold"])?;
            ensure!(hold >= Decimal::ZERO, "Negative HyperCore order hold");
            let index = row["token"].as_u64();
            let token = index.and_then(|id| markets.tokens.get(&id));
            let coin = row["coin"].as_str().context("Missing spot balance coin")?;
            ensure!(
                coin.len() <= 128 && !coin.chars().any(char::is_control),
                "Invalid spot balance coin"
            );
            let id = token.map(|t| t.id.clone()).unwrap_or_else(|| {
                index
                    .map(|i| format!("unknown-token:{i}"))
                    .unwrap_or_else(|| format!("unknown-coin:{coin}"))
            });
            ensure!(seen.insert(id.clone()), "Duplicate HyperCore spot holding");
            if amount == Decimal::ZERO {
                continue;
            }
            let name = token.map_or(coin, |token| token.name.as_str());
            let trust = if self.filter.allow.contains(&id) {
                TokenTrust::UserAllowed
            } else if id == HYPE {
                TokenTrust::Native
            } else if token.is_some() {
                TokenTrust::Listed
            } else {
                TokenTrust::Unverified
            };
            let price = markets.prices.get(&id).copied();
            let mut position = empty_position(id.clone(), name.into());
            position.mint = Some(id.clone());
            position.amount = Some(amount);
            position.reserved_amount = Some(hold);
            position.accounts = vec![id.clone()];
            position.trust = if amount < Decimal::ZERO {
                None
            } else {
                Some(trust)
            };
            // User ignore rules cannot hide a negative balance/liability.
            position.ignored = amount > Decimal::ZERO && self.filter.ignore.contains(&id);
            if trust.accepted() || amount < Decimal::ZERO {
                set_value(&mut position, amount, price)?;
            }
            position.details = format!(
                "HyperCore token {id} · token index {index:?} · API coin {coin} · {trust:?}\nTotal {amount} {name}; order hold {hold} is already included in total and is not added again.\nMetadata comes from HyperCore's exchange listing, not an independent token audit. Mark quotes are converted through listed quote assets to the USDC reference unit. Unsupported/outcome tokens remain unpriced."
            );
            positions.push(position);
        }
        Ok(positions)
    }

    fn perp_position(
        &self,
        dex: &Dex,
        received: &crate::http::Received,
        markets: &Markets,
        mode: &str,
    ) -> Result<Option<Position>> {
        let value = &received.value;
        let time = value["time"]
            .as_i64()
            .context("Missing perp state timestamp")?;
        let age = received
            .at
            .as_millisecond()
            .checked_sub(time)
            .context("Invalid perp timestamp")?;
        ensure!(
            (-5000..=(self.config.max_state_age_seconds as i64 * 1000)).contains(&age),
            "HyperCore perp state was stale or future-dated at receipt"
        );
        let summary = &value["marginSummary"];
        let equity = decimal(&summary["accountValue"])?;
        let margin = decimal(&summary["totalMarginUsed"])?;
        let notional = decimal(&summary["totalNtlPos"])?;
        ensure!(
            margin >= Decimal::ZERO && notional >= Decimal::ZERO,
            "Invalid perp margin/notional"
        );
        let rows = bounded_rows(&value["assetPositions"], "perp positions")?;
        let mut details = Vec::new();
        let mut coins = BTreeSet::new();
        for row in rows {
            let p = &row["position"];
            let coin = p["coin"].as_str().context("Missing perp coin")?;
            ensure!(
                coin.len() <= 128 && !coin.chars().any(char::is_control) && coins.insert(coin),
                "Invalid/duplicate perp coin"
            );
            ensure!(
                if dex.name.is_empty() {
                    !coin.contains(':')
                } else {
                    coin.starts_with(&format!("{}:", dex.name))
                },
                "Perp state belongs to another DEX"
            );
            let size = decimal(&p["szi"])?;
            let pnl = decimal(&p["unrealizedPnl"])?;
            let exposure = decimal(&p["positionValue"])?;
            details.push(format!("{coin}: signed size {size}; entry {}; notional {exposure}; unrealized PnL {pnl}; leverage {}; liquidation {}; margin {}",
                p["entryPx"],p["leverage"],p["liquidationPx"],p["marginUsed"]));
        }
        if equity == Decimal::ZERO && margin == Decimal::ZERO && rows.is_empty() {
            return Ok(None);
        }
        let venue = if dex.name.is_empty() {
            "native"
        } else {
            &dex.name
        };
        let unified = ["unifiedAccount", "portfolioMargin"].contains(&mode);
        let mut position = empty_position(
            format!("perps:{}", dex.name),
            format!(
                "{venue} margin · {} contracts{}",
                rows.len(),
                if unified { " · in spot" } else { "" }
            ),
        );
        let collateral = markets.tokens.get(&dex.collateral);
        if unified {
            // The documented source of truth is spot for these account modes.
            // This row is an account/exposure overview, not a second equity claim.
            set_value(&mut position, Decimal::ZERO, Some(Decimal::ONE))?;
        } else {
            set_value(
                &mut position,
                equity,
                collateral.and_then(|t| markets.prices.get(&t.id)).copied(),
            )?;
        }
        position.details = format!(
            "Perp DEX {venue} · API state time {time} · collateral token {}\nReported account equity {equity}; margin used {margin}; total notional {notional}.\n{}\n{}",
            collateral.map_or_else(
                || dex.collateral.to_string(),
                |t| format!("{} ({})", t.name, t.id)
            ),
            if unified {
                "Trading balance is counted in Spot for unified/portfolio-margin accounts. This exposure overview adds zero to net worth."
            } else {
                "Equity already includes open-position PnL and margin. Notional, unrealized PnL, withdrawable amounts and margin used are not added a second time."
            },
            details.join("\n")
        );
        Ok(Some(position))
    }
}

fn vault_positions(value: &Value) -> Result<Vec<Position>> {
    let mut positions = Vec::new();
    let mut seen = BTreeSet::new();
    for row in bounded_rows(value, "vault equities")? {
        let vault = row["vaultAddress"]
            .as_str()
            .context("Missing vault address")?
            .to_ascii_lowercase();
        ensure!(
            valid_ethereum_address(&vault) && seen.insert(vault.clone()),
            "Invalid/duplicate HyperCore vault"
        );
        let equity = decimal(&row["equity"])?;
        if equity == Decimal::ZERO {
            continue;
        }
        let mut position = empty_position(
            vault.clone(),
            format!("Vault {}…{}", &vault[..8], &vault[vault.len() - 4..]),
        );
        set_value(&mut position, equity, Some(Decimal::ONE))?;
        position.accounts = vec![vault.clone()];
        position.price_source = Some("HyperCore userVaultEquities · USD equity".into());
        position.details = format!(
            "Vault {vault}\nThis wallet's reported equity is {equity} USD, including vault PnL. No vault AUM, deposit principal or additional PnL is added. Lockup timestamp: {}.\nVault holdings are not recursively added as separate wallet balances.",
            row["lockedUntilTimestamp"]
        );
        positions.push(position);
    }
    Ok(positions)
}

fn staking_positions(value: &Value, markets: &Markets) -> Result<Vec<Position>> {
    let mut components = Vec::new();
    let mut total = Decimal::ZERO;
    let price = markets.prices.get(HYPE).copied();
    for (field, kind) in [
        ("delegated", "delegated"),
        ("undelegated", "undelegated"),
        ("totalPendingWithdrawal", "pending withdrawal"),
    ] {
        let amount = decimal(&value[field])?;
        ensure!(
            amount >= Decimal::ZERO,
            "Negative HyperCore staking balance"
        );
        total = total
            .checked_add(amount)
            .context("Staking balance overflow")?;
        if amount == Decimal::ZERO {
            continue;
        }
        components.push(AssetComponent {
            mint: HYPE.into(),
            symbol: "HYPE".into(),
            amount,
            kind: kind.into(),
            trust: TokenTrust::Native,
            price_usd: price,
            price_slot: None,
            price_source: Some("HyperCore spot mark / USDC".into()),
            value_usd: price.and_then(|p| p.checked_mul(amount)),
        });
    }
    if total == Decimal::ZERO {
        return Ok(Vec::new());
    }
    let mut position = empty_position("hype-staking".into(), "HYPE staking / withdrawals".into());
    set_value(&mut position, total, price)?;
    position.components = components;
    position.details = format!(
        "{total} HYPE across delegated principal, undelegated staking balance and pending withdrawals; counted once and separately from spot HYPE. Pending withdrawal count: {}. No historical staking rewards are added again. HYPE metadata present: {}.",
        value["nPendingWithdrawals"],
        markets.hype().is_some()
    );
    Ok(vec![position])
}

fn borrow_lend_coverage(value: &Value, markets: &Markets) -> Result<Vec<Position>> {
    let mut positions = Vec::new();
    let mut seen = BTreeSet::new();
    for row in bounded_rows(&value["tokenToState"], "borrow/lend state")? {
        let pair = row.as_array().context("Invalid borrow/lend token state")?;
        ensure!(pair.len() == 2, "Invalid borrow/lend token state length");
        let token = pair[0]
            .as_u64()
            .context("Missing borrow/lend token index")?;
        ensure!(seen.insert(token), "Duplicate borrow/lend token");
        let supply = decimal(&pair[1]["supply"]["value"])?;
        let borrow = decimal(&pair[1]["borrow"]["value"])?;
        ensure!(
            supply >= Decimal::ZERO && borrow >= Decimal::ZERO,
            "Negative borrow/lend claim"
        );
        if supply == Decimal::ZERO && borrow == Decimal::ZERO {
            continue;
        }
        let name = markets
            .tokens
            .get(&token)
            .map_or_else(|| token.to_string(), |t| t.name.clone());
        let mut position = empty_position(
            format!("borrow-lend:{token}"),
            format!("{name} supply / borrow · unreconciled"),
        );
        position.valuation_error = Some("Native borrow/lend balances need reconciliation with portfolio-margin spot totals; not valued to avoid omitted debt or double counting".into());
        position.details = format!(
            "Token {token}: accrued supply {supply}, accrued borrow {borrow}. Health {}. This position is explicitly unpriced until native borrow/lend and unified spot balance reconciliation is supported.",
            value["health"]
        );
        positions.push(position);
    }
    Ok(positions)
}

fn bounded_rows<'a>(value: &'a Value, label: &str) -> Result<&'a Vec<Value>> {
    let rows = value
        .as_array()
        .with_context(|| format!("Invalid HyperCore {label}"))?;
    ensure!(rows.len() <= 10_000, "HyperCore {label} exceeds limit");
    Ok(rows)
}

fn empty_position(id: String, name: String) -> Position {
    Position {
        id,
        name,
        mint: None,
        amount: None,
        accounts: Vec::new(),
        components: Vec::new(),
        valuation_error: None,
        reserved_amount: None,
        assets_usd: None,
        debt_usd: None,
        net_usd: None,
        price_usd: None,
        price_slot: None,
        price_source: None,
        details: String::new(),
        ignored: false,
        trust: None,
        ltv: None,
        liquidation_ltv: None,
    }
}

fn set_value(position: &mut Position, amount: Decimal, price: Option<Decimal>) -> Result<()> {
    position.price_usd = price;
    position.price_source = Some("HyperCore spot mark / USDC reference".into());
    if let Some(price) = price {
        let value = amount
            .checked_mul(price)
            .context("HyperCore valuation overflow")?;
        position.assets_usd = Some(value.max(Decimal::ZERO));
        position.debt_usd = Some(
            Decimal::ZERO
                .checked_sub(value.min(Decimal::ZERO))
                .context("HyperCore debt overflow")?,
        );
        position.net_usd = Some(value);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn perp_state_age_is_checked_at_receipt_instead_of_at_the_end_of_other_reads() {
        let config = toml::from_str(
            "[[wallets]]\nlabel='Fixture'\naddress='0x1111111111111111111111111111111111111111'\n",
        )
        .unwrap();
        let reader = Hyperliquid::new(config, Default::default()).unwrap();
        let markets = Markets {
            tokens: BTreeMap::new(),
            prices: BTreeMap::new(),
        };
        let dex = Dex {
            name: String::new(),
            collateral: 0,
        };
        let time = 1_700_000_000_000_i64;
        let mut response = crate::http::Received {
            value: json!({"time":time,"marginSummary":{"accountValue":"0","totalMarginUsed":"0","totalNtlPos":"0"},"assetPositions":[]}),
            at: jiff::Timestamp::from_millisecond(time + 1000).unwrap(),
        };
        assert!(
            reader
                .perp_position(&dex, &response, &markets, "default")
                .unwrap()
                .is_none()
        );
        response.at = jiff::Timestamp::from_millisecond(time + 30_001).unwrap();
        assert!(
            reader
                .perp_position(&dex, &response, &markets, "default")
                .is_err()
        );
        response.at = jiff::Timestamp::from_millisecond(time - 6000).unwrap();
        assert!(
            reader
                .perp_position(&dex, &response, &markets, "default")
                .is_err()
        );
    }
}
