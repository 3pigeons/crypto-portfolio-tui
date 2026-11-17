//! Wallet indexes supply identities only. RPC remains authoritative for every
//! balance and claim. Index errors report incomplete discovery without a full scan.
use super::{
    address,
    convex::ConvexPool,
    discovery::{CurvePool, PendleMarket},
    wallet_indexes::WalletIndex,
};
use crate::chains::evm::{Evm, bootstrap::Registry, reconciliation::SessionDiscovery, rpc::Block};
use alloy_primitives::Address;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{collections::BTreeSet, str::FromStr};

#[derive(Default)]
pub(super) struct WalletHints {
    curve: Vec<Option<Value>>,
    pendle: Vec<Option<Value>>,
    wallets: Vec<WalletIndex>,
    convex: Option<std::result::Result<Vec<ConvexPool>, String>>,
    attempted: bool,
}

fn identity(value: &Value) -> Result<String> {
    let raw = value.as_str().context("Missing indexed address")?;
    let parsed = Address::from_str(raw)?;
    ensure!(parsed != Address::ZERO, "Zero indexed address");
    Ok(address(parsed))
}
fn pendle_identity(value: &Value) -> Result<String> {
    let (chain, raw) = value
        .as_str()
        .context("Missing Pendle identity")?
        .split_once('-')
        .context("Missing Pendle identity chain")?;
    ensure!(chain == "1", "Wrong Pendle identity chain");
    identity(&Value::String(raw.into()))
}

fn pendle_tokens(
    value: &Value,
    markets: &[PendleMarket],
    limit: usize,
) -> Result<BTreeSet<String>> {
    let chains = value["positions"]
        .as_array()
        .context("Missing Pendle positions")?;
    ensure!(chains.len() <= 100, "Too many Pendle chains");
    let mut seen = false;
    let mut tokens = BTreeSet::new();
    for chain in chains {
        let chain_id = chain["chainId"].as_u64().context("Missing Pendle chain")?;
        if chain_id != 1 {
            continue;
        }
        ensure!(!seen, "Duplicate Pendle chain");
        seen = true;
        ensure!(
            chain["errorMessage"].is_null() || chain["errorMessage"] == "",
            "Pendle index error"
        );
        let updated = chain["updatedAt"]
            .as_str()
            .context("Missing Pendle index time")?
            .parse::<jiff::Timestamp>()?;
        let age = jiff::Timestamp::now().duration_since(updated).as_secs();
        ensure!((-60..=172800).contains(&age), "Stale Pendle identity index");
        let mut count = 0;
        for (field, total) in [
            ("openPositions", "totalOpen"),
            ("closedPositions", "totalClosed"),
            ("syPositions", "totalSy"),
        ] {
            let rows = chain[field]
                .as_array()
                .context("Missing Pendle position list")?;
            count += rows.len();
            ensure!(
                count <= limit && chain[total].as_u64() == Some(rows.len() as u64),
                "Incomplete Pendle positions"
            );
            for row in rows {
                if field == "syPositions" {
                    let sy = pendle_identity(&row["syId"])?;
                    ensure!(markets.iter().any(|m| m.sy == sy), "Unknown Pendle SY");
                    tokens.insert(sy);
                } else {
                    let id = pendle_identity(&row["marketId"])?;
                    let market = markets
                        .iter()
                        .find(|m| m.market == id)
                        .context("Unknown Pendle market")?;
                    // Include closed markets: zero receipt balances do not prove
                    // that previously accrued interest or rewards were claimed.
                    tokens.extend([
                        market.market.clone(),
                        market.pt.clone(),
                        market.yt.clone(),
                        market.sy.clone(),
                    ]);
                }
            }
        }
    }
    Ok(tokens)
}

fn curve_tokens(value: &Value, pools: &[CurvePool], limit: usize) -> Result<BTreeSet<String>> {
    ensure!(value["chain"] == "ethereum", "Wrong Curve identity chain");
    let rows = value["positions"]
        .as_array()
        .context("Missing Curve positions")?;
    ensure!(rows.len() <= limit, "Too many Curve positions");
    let mut tokens = BTreeSet::new();
    for row in rows {
        let id = identity(&row["pool_address"])?;
        let pool = pools
            .iter()
            .find(|p| p.pool == id)
            .context("Unknown Curve pool")?;
        tokens.insert(pool.lp.clone());
        tokens.extend(pool.gauge.iter().cloned());
    }
    Ok(tokens)
}

impl Evm {
    pub(super) async fn bootstrap_wallet_hints(
        &self,
        needed: bool,
        block: &Block,
    ) -> Result<WalletHints> {
        if !needed {
            return Ok(WalletHints::default());
        }
        let fetch = |curve: bool| async move {
            let enabled = if curve {
                self.config.protocols.curve
            } else {
                self.config.protocols.pendle
            };
            if !enabled {
                return Vec::new();
            }
            let urls: Vec<String> = self
                .config
                .wallets
                .iter()
                .map(|wallet| {
                    if curve {
                        format!(
                            "{}/{}/positions",
                            self.config
                                .protocols
                                .curve_positions_api_url
                                .trim_end_matches('/'),
                            wallet.address
                        )
                    } else {
                        format!(
                            "{}/{}?filterUsd=0",
                            self.config
                                .protocols
                                .pendle_positions_api_url
                                .trim_end_matches('/'),
                            wallet.address
                        )
                    }
                })
                .collect();
            let requests: Vec<_> = urls
                .into_iter()
                .map(|url| {
                    let http = self.http.clone();
                    async move {
                        http.json(
                            http.client
                                .get(url)
                                .header(reqwest::header::USER_AGENT, "Mozilla/5.0"),
                        )
                        .await
                        .ok()
                    }
                })
                .collect();
            crate::scheduling::ordered(4, requests).await
        };
        let convex = async {
            if self.config.protocols.convex {
                Some(
                    self.bootstrap_convex_catalog()
                        .await
                        .map(|v| v.as_ref().clone())
                        .map_err(|e| format!("{e:#}")),
                )
            } else {
                None
            }
        };
        let (curve, pendle, wallets, convex) = crate::scheduling::settle4(
            ("Curve wallet hints", fetch(true)),
            ("Pendle wallet hints", fetch(false)),
            ("wallet token hints", self.bootstrap_wallet_indexes(block)),
            ("Convex wallet hints", convex),
        )
        .await;
        Ok(WalletHints {
            curve,
            pendle,
            wallets,
            convex,
            attempted: true,
        })
    }

    pub(super) fn resolve_wallet_hints(
        &self,
        hints: WalletHints,
        curves: &[CurvePool],
        pendles: &[PendleMarket],
        registry: &Registry,
        discovery: &mut SessionDiscovery,
    ) -> Vec<BTreeSet<String>> {
        let mut candidates = vec![BTreeSet::new(); self.config.wallets.len()];
        if !hints.attempted {
            return candidates;
        }
        discovery.discovery_notices.clear();
        discovery
            .wallet_tokens
            .resize_with(candidates.len(), BTreeSet::new);
        discovery
            .wallet_inventory_available
            .resize(candidates.len(), false);
        discovery.curve_candidates = vec![BTreeSet::new(); candidates.len()];
        discovery.convex_candidates = vec![BTreeSet::new(); candidates.len()];
        discovery.convex_reward_candidates = vec![BTreeSet::new(); candidates.len()];
        discovery.pendle_indexed_tokens = vec![BTreeSet::new(); candidates.len()];
        if let Some(convex) = hints.convex {
            match convex {
                Ok(pools) => for pool in pools {
                    if !discovery.convex_pools.iter().any(|old| old.pid == pool.pid) {
                        discovery.convex_pools.push(pool);
                    }
                },
                Err(_) => discovery.discovery_notices.push("Convex discovery incomplete: pool identity API unavailable or inconsistent; no catalog-wide scan was performed".into()),
            }
        }
        let all_pendle: BTreeSet<_> = pendles
            .iter()
            .flat_map(|m| [m.market.clone(), m.pt.clone(), m.yt.clone(), m.sy.clone()])
            .collect();
        for (wallet, tokens) in candidates.iter_mut().enumerate() {
            let mut known = hints
                .wallets
                .get(wallet)
                .map(|index| index.tokens.clone())
                .unwrap_or_default();
            known.extend(registry.tokens.keys().cloned());
            if let Some(index) = hints.wallets.get(wallet) {
                discovery.wallet_tokens[wallet].extend(index.tokens.iter().cloned());
                discovery.wallet_inventory_available[wallet] = index.tokens_complete;
                discovery
                    .discovery_notices
                    .extend(index.notices.iter().cloned());
                discovery.convex_candidates[wallet].extend(index.convex_pids.iter().copied());
            }
            if self.config.protocols.curve {
                match hints.curve.get(wallet).and_then(Option::as_ref)
                    .and_then(|v| curve_tokens(v, curves, self.config.protocols.max_positions_per_wallet).ok()) {
                    Some(indexed) => known.extend(indexed),
                    // The Curve endpoint is supplementary: token inventory and
                    // staking history independently cover our supported custody.
                    None if hints.wallets.get(wallet).is_some_and(|index| index.notices.is_empty()) => {},
                    None => discovery.discovery_notices.push(format!("Curve discovery incomplete for {}: wallet positions API unavailable or inconsistent; using indexed receipts and staking history", self.config.wallets[wallet].address)),
                }
                for pool in curves {
                    let touched = known.contains(&pool.lp)
                        || pool.gauge.as_ref().is_some_and(|gauge| {
                            known.contains(gauge)
                                || hints
                                    .wallets
                                    .get(wallet)
                                    .is_some_and(|index| index.staking_contracts.contains(gauge))
                        });
                    if touched {
                        tokens.insert(pool.lp.clone());
                        discovery.curve_candidates[wallet].extend(pool.gauge.iter().cloned());
                    }
                }
            }
            if self.config.protocols.convex {
                if let Some(index) = hints.wallets.get(wallet) {
                    discovery.convex_reward_candidates[wallet].extend(
                        index
                            .staked_contracts
                            .iter()
                            .filter(|contract| {
                                !discovery
                                    .convex_pools
                                    .iter()
                                    .any(|pool| &pool.rewards == *contract)
                            })
                            .cloned(),
                    );
                }
                for pool in &discovery.convex_pools {
                    if known.contains(&pool.deposit)
                        || known.contains(&pool.rewards)
                        || hints
                            .wallets
                            .get(wallet)
                            .is_some_and(|index| index.staking_contracts.contains(&pool.rewards))
                    {
                        discovery.convex_candidates[wallet].insert(pool.pid);
                    }
                }
            }
            if self.config.protocols.pendle {
                match hints.pendle.get(wallet).and_then(Option::as_ref)
                    .and_then(|v| pendle_tokens(v, pendles, self.config.protocols.max_positions_per_wallet).ok()) {
                    Some(indexed) => {discovery.pendle_indexed_tokens[wallet].extend(indexed);}
                    None => discovery.discovery_notices.push(format!("Pendle discovery incomplete for {}: wallet positions API unavailable or inconsistent; using indexed receipts", self.config.wallets[wallet].address)),
                }
                discovery.pendle_indexed_tokens[wallet]
                    .extend(known.intersection(&all_pendle).cloned());
                tokens.extend(discovery.pendle_indexed_tokens[wallet].iter().cloned());
            }
        }
        discovery.retry_wallet_discovery = !discovery.discovery_notices.is_empty();
        candidates
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MARKET: &str = "0x1111111111111111111111111111111111111111";
    const PT: &str = "0x2222222222222222222222222222222222222222";
    const YT: &str = "0x3333333333333333333333333333333333333333";
    const SY: &str = "0x4444444444444444444444444444444444444444";
    fn markets() -> Vec<PendleMarket> {
        vec![PendleMarket {
            market: MARKET.into(),
            pt: PT.into(),
            yt: YT.into(),
            sy: SY.into(),
            name: "Yield".into(),
            rewards: vec![],
        }]
    }
    fn positions() -> Value {
        json!({"positions":[{
            "chainId":1,"totalOpen":0,"totalClosed":1,"totalSy":1,
            "openPositions":[],"closedPositions":[{"marketId":format!("1-{MARKET}"),"balance":"malformed quantity deliberately ignored"}],
            "syPositions":[{"syId":format!("1-{SY}"),"balance":"999999999999999999999999999999999999"}],
            "updatedAt":jiff::Timestamp::now().to_string()
        }]})
    }
    #[test]
    fn closed_markets_and_sy_are_identities_only() {
        let tokens = pendle_tokens(&positions(), &markets(), 2).unwrap();
        assert_eq!(
            tokens,
            [MARKET, PT, YT, SY].into_iter().map(String::from).collect()
        );
        assert!(pendle_tokens(&positions(), &markets(), 1).is_err());
        assert!(
            pendle_tokens(&json!({"positions":[]}), &[], 1)
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn inconsistent_or_stale_indexes_are_rejected() {
        for (field, value) in [
            ("totalClosed", json!(2)),
            ("errorMessage", json!("partial results")),
            ("updatedAt", json!("2020-01-01T00:00:00Z")),
            (
                "closedPositions",
                json!([{"marketId":format!("2-{MARKET}")}]),
            ),
            ("syPositions", json!([{"syId":format!("1-{PT}")}])),
        ] {
            let mut input = positions();
            input["positions"][0][field] = value;
            assert!(pendle_tokens(&input, &markets(), 10).is_err(), "{field}");
        }
        let mut duplicate = positions();
        let chain = duplicate["positions"][0].clone();
        duplicate["positions"].as_array_mut().unwrap().push(chain);
        assert!(pendle_tokens(&duplicate, &markets(), 10).is_err());
        assert!(pendle_tokens(&positions(), &[], 10).is_err());
    }
    #[test]
    fn index_failures_are_scoped_to_the_affected_wallet() {
        use crate::config::{ChainSettings, Config};
        let config: Config = toml::from_str(
            r#"[[wallets]]
label="Indexed"
address="0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
chains = ["ethereum"]

[[wallets]]
label="Unavailable"
address="0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
chains = ["ethereum"]


[chains.ethereum]
rpc_url="https://example.com"
rpc_url_env="ETHEREUM_RPC_URL"
[chains.ethereum.protocols]
curve=false
"#,
        )
        .unwrap();
        let ChainSettings::Ethereum(chain) = config.chains["ethereum"].clone() else {
            unreachable!()
        };
        let ethereum = Evm::new(chain, config.tokens).unwrap();
        let registry = Registry {
            tokens: Default::default(),
            error: None,
        };
        let hints = WalletHints {
            curve: vec![],
            pendle: vec![Some(json!({"positions":[]})), None],
            attempted: true,
            ..Default::default()
        };
        let mut discovery = SessionDiscovery::default();
        let candidates =
            ethereum.resolve_wallet_hints(hints, &[], &markets(), &registry, &mut discovery);
        assert!(candidates[0].is_empty());
        assert!(candidates[1].is_empty());
        assert!(discovery.retry_wallet_discovery);
        assert_eq!(discovery.discovery_notices.len(), 1);
    }

    #[test]
    fn curve_index_cannot_supply_an_unknown_pool_or_another_chain() {
        assert!(
            curve_tokens(&json!({"chain":"ethereum","positions":[]}), &[], 1)
                .unwrap()
                .is_empty()
        );
        assert!(curve_tokens(&json!({"chain":"arbitrum","positions":[]}), &[], 1).is_err());
        assert!(
            curve_tokens(
                &json!({"chain":"ethereum","positions":[{"pool_address":MARKET}]}),
                &[],
                1
            )
            .is_err()
        );
    }
}
