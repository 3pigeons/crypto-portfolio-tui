//! Startup protocol catalogs and receipt identity discovery. Recurring wallet
//! events come from ethereum/activity; no API or cached quantity enters valuation.
use super::{address, call, decode};
use crate::chains::evm::{
    Evm,
    abi::ERC20,
    reconciliation::{SessionDiscovery, WalletActivity},
    rpc::Block,
};
use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
    sync::Arc,
};

#[derive(Clone)]
pub(crate) struct CurvePool {
    pub pool: String,
    pub lp: String,
    pub gauge: Option<String>,
    pub name: String,
    pub coins: Vec<String>,
}
#[derive(Clone)]
pub(crate) struct PendleMarket {
    pub market: String,
    pub pt: String,
    pub yt: String,
    pub sy: String,
    pub name: String,
    pub rewards: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct ReceiptInventory {
    funded: Vec<BTreeSet<String>>,
    unknown: Vec<BTreeSet<String>>,
}

impl ReceiptInventory {
    pub fn forget_empty(&mut self, wallet: usize, contract: &str) {
        self.funded[wallet].remove(contract);
    }
}

fn contract(value: &Value) -> Result<String> {
    let addr = Address::from_str(
        value
            .as_str()
            .context("Missing protocol contract address")?,
    )?;
    ensure!(addr != Address::ZERO, "Zero protocol contract address");
    Ok(address(addr))
}
fn label(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or("Position")
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect()
}

impl Evm {
    pub(super) async fn bootstrap_curve_catalog(&self) -> Result<Arc<Vec<CurvePool>>> {
        self.bootstrap_state
            .curve
            .get_or_try_init(|| async {
                let result = async {
                    let value = self
                        .http
                        .json(self.http.client.get(&self.config.protocols.curve_api_url))
                        .await?;
                    ensure!(value["success"] == true, "Curve directory reported failure");
                    let rows = value["data"]["poolData"]
                        .as_array()
                        .context("Invalid Curve directory")?;
                    ensure!(rows.len() <= 20000, "Curve directory is unexpectedly large");
                    let mut pools = BTreeMap::new();
                    for row in rows {
                        let lp = contract(&row["lpTokenAddress"])?;
                        let pool = contract(&row["address"])?;
                        let coins = row["coinsAddresses"]
                            .as_array()
                            .context("Missing Curve coins")?
                            .iter()
                            .map(|v| {
                                Address::from_str(v.as_str().context("Invalid Curve coin")?)
                                    .map_err(anyhow::Error::from)
                            })
                            .collect::<Result<Vec<_>>>()?
                            .into_iter()
                            .filter(|v| *v != Address::ZERO)
                            .map(address)
                            .collect::<Vec<_>>();
                        ensure!((2..=8).contains(&coins.len()), "Invalid Curve coin count");
                        let gauge = row["gaugeAddress"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(Address::from_str)
                            .transpose()?
                            .filter(|a| *a != Address::ZERO)
                            .map(address);
                        if let Some(old) = pools.insert(
                            lp.clone(),
                            CurvePool {
                                pool: pool.clone(),
                                lp,
                                gauge,
                                name: label(&row["name"]),
                                coins,
                            },
                        ) {
                            ensure!(old.pool == pool, "Ambiguous Curve LP directory entry");
                        }
                    }
                    Ok::<_, anyhow::Error>(Arc::new(pools.into_values().collect()))
                }
                .await;
                result.context("Curve bootstrap directory")
            })
            .await
            .cloned()
    }

    pub(super) async fn bootstrap_convex_catalog(
        &self,
    ) -> Result<Arc<Vec<super::convex::ConvexPool>>> {
        self.bootstrap_state
            .convex
            .get_or_try_init(|| async {
                let value = self
                    .http
                    .json(self.http.client.get(&self.config.protocols.convex_api_url))
                    .await?;
                let rows = value["pools"]
                    .as_array()
                    .context("Missing Convex pool directory")?;
                ensure!(rows.len() <= 5000, "Convex directory exceeds limit");
                let mut pools = BTreeMap::new();
                for row in rows {
                    let metadata = &row["convexPoolData"];
                    let pid = metadata["id"].as_u64().context("Missing Convex pool ID")?;
                    ensure!(pid < 5000, "Convex pool ID exceeds limit");
                    let pool = super::convex::ConvexPool {
                        pid: pid as usize,
                        verified: false,
                        lp: contract(&row["lpTokenAddress"])?,
                        deposit: contract(&metadata["token"])?,
                        rewards: contract(&metadata["crvRewards"])?,
                        extras: Vec::new(),
                    };
                    ensure!(
                        pools.insert(pool.pid, pool).is_none(),
                        "Duplicate Convex pool ID"
                    );
                }
                Ok::<_, anyhow::Error>(Arc::new(pools.into_values().collect()))
            })
            .await
            .cloned()
    }

    pub(super) async fn bootstrap_pendle_catalog(&self) -> Result<Arc<Vec<PendleMarket>>> {
        self.bootstrap_state
            .pendle
            .get_or_try_init(|| async {
                let result = async {
                    let mut markets = BTreeMap::new();
                    let mut skip = 0;
                    loop {
                        let value = self
                            .http
                            .json(
                                self.http
                                    .client
                                    .get(&self.config.protocols.pendle_api_url)
                                    .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
                                    .query(&[("chainId", 1_usize), ("limit", 100), ("skip", skip)]),
                            )
                            .await?;
                        let total = value["total"]
                            .as_u64()
                            .context("Missing Pendle directory count")?
                            as usize;
                        ensure!(total <= 20000, "Pendle directory is unexpectedly large");
                        let rows = value["results"]
                            .as_array()
                            .context("Invalid Pendle directory")?;
                        for row in rows {
                            ensure!(
                                row["chainId"] == 1,
                                "Pendle directory returned another chain"
                            );
                            let parse = |field: &str| -> Result<String> {
                                let raw = row[field]
                                    .as_str()
                                    .context("Missing Pendle token address")?;
                                let (chain, raw) = raw
                                    .split_once('-')
                                    .context("Missing Pendle token chain ID")?;
                                ensure!(chain == "1", "Pendle token belongs to another chain");
                                contract(&Value::String(raw.into()))
                            };
                            let market = contract(&row["address"])?;
                            ensure!(
                                markets
                                    .insert(
                                        market.clone(),
                                        PendleMarket {
                                            market,
                                            pt: parse("pt")?,
                                            yt: parse("yt")?,
                                            sy: parse("sy")?,
                                            name: label(&row["name"]),
                                            rewards: row["rewardTokens"]
                                                .as_array()
                                                .context("Missing Pendle reward directory")?
                                                .iter()
                                                .map(|value| {
                                                    let raw = value
                                                        .as_str()
                                                        .context("Invalid Pendle reward address")?;
                                                    let (chain, token) =
                                                        raw.split_once('-').context(
                                                            "Missing Pendle reward chain ID",
                                                        )?;
                                                    ensure!(
                                                        chain == "1",
                                                        "Pendle reward is on another chain"
                                                    );
                                                    contract(&Value::String(token.into()))
                                                })
                                                .collect::<Result<Vec<_>>>()?
                                        }
                                    )
                                    .is_none(),
                                "Duplicate Pendle directory market"
                            );
                        }
                        skip += rows.len();
                        if skip >= total {
                            break;
                        }
                        ensure!(!rows.is_empty(), "Incomplete Pendle directory pagination");
                    }
                    Ok::<_, anyhow::Error>(Arc::new(markets.into_values().collect()))
                }
                .await;
                result.context("Pendle bootstrap directory")
            })
            .await
            .cloned()
    }

    pub(super) async fn discover_wallet_contracts(
        &self,
        contracts: &BTreeSet<String>,
        block: &Block,
        discovery: &mut SessionDiscovery,
        activity: &[WalletActivity],
        bootstrap_candidates: &[BTreeSet<String>],
    ) -> Result<(Vec<BTreeSet<String>>, Vec<String>)> {
        if contracts.is_empty() {
            let empty = vec![BTreeSet::new(); self.config.wallets.len()];
            if discovery.receipts.is_none() {
                discovery.receipts = Some(ReceiptInventory {
                    funded: empty.clone(),
                    unknown: empty.clone(),
                });
            }
            return Ok((empty, Vec::new()));
        }
        let previous = discovery.receipts.as_ref();
        let cold = previous.is_none();
        let count = self.config.wallets.len();
        let mut funded = previous
            .map(|p| p.funded.clone())
            .unwrap_or_else(|| vec![BTreeSet::new(); count]);
        let mut unknown = previous
            .map(|p| p.unknown.clone())
            .unwrap_or_else(|| vec![BTreeSet::new(); count]);
        let mut candidates = unknown.clone();
        for (candidate, indexed) in candidates.iter_mut().zip(bootstrap_candidates) {
            candidate.extend(indexed.iter().cloned());
        }
        for (wallet, events) in activity.iter().enumerate() {
            candidates[wallet].extend(events.transfers.intersection(contracts).cloned());
        }
        let mut calls = Vec::new();
        let mut queries = Vec::new();
        for (wallet, tokens) in candidates.iter().enumerate() {
            for mint in tokens {
                let mut request = call(
                    mint,
                    ERC20::balanceOfCall {
                        wallet: Address::from_str(&self.config.wallets[wallet].address)?,
                    },
                )?;
                request.allowFailure = true;
                calls.push(request);
                queries.push((wallet, mint.clone()));
            }
        }
        for ((wallet, mint), result) in queries
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            match decode::<ERC20::balanceOfCall>(&result) {
                Ok(amount) => {
                    unknown[wallet].remove(&mint);
                    if amount != U256::ZERO || !cold {
                        funded[wallet].insert(mint);
                    }
                }
                Err(_) => {
                    unknown[wallet].insert(mint);
                }
            }
        }
        let mut notices = Vec::new();
        for (wallet, tokens) in unknown.iter().enumerate() {
            if !tokens.is_empty() {
                notices.push(format!("Protocol receipt coverage unknown for {} contracts in wallet {} because balance reads reverted; retried on each refresh. Contracts: {}",tokens.len(),self.config.wallets[wallet].address,tokens.iter().cloned().collect::<Vec<_>>().join(", ")));
            }
        }
        discovery.receipts = Some(ReceiptInventory {
            funded: funded.clone(),
            unknown,
        });
        Ok((funded, notices))
    }
}

#[cfg(test)]
mod catalog_cache_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};

    fn reader(url: &str) -> Evm {
        let config=toml::from_str(&format!(
            "rpc_url='{url}/rpc'\n[[wallets]]\nlabel='Fixture'\naddress='0x9999999999999999999999999999999999999999'\n[protocols]\ncurve_api_url='{url}/catalog'\npendle_api_url='{url}/catalog'\n"
        )).unwrap();
        Evm::new(config, Default::default()).unwrap()
    }
    fn catalog(curve: bool) -> Value {
        if curve {
            serde_json::json!({"success":true,"data":{"poolData":[{
                "address":"0x1111111111111111111111111111111111111111",
                "lpTokenAddress":"0x2222222222222222222222222222222222222222",
                "coinsAddresses":["0x3333333333333333333333333333333333333333","0x4444444444444444444444444444444444444444"],"name":"Fixture"
            }]}})
        } else {
            serde_json::json!({"total":1,"results":[{
                "chainId":1,"address":"0x5555555555555555555555555555555555555555",
                "pt":"1-0x6666666666666666666666666666666666666666",
                "yt":"1-0x7777777777777777777777777777777777777777",
                "sy":"1-0x8888888888888888888888888888888888888888","name":"Fixture","rewardTokens":[]
            }]})
        }
    }
    async fn load(reader: &Evm, curve: bool) -> Result<usize> {
        if curve {
            reader
                .bootstrap_curve_catalog()
                .await
                .map(|rows| rows.len())
        } else {
            reader
                .bootstrap_pendle_catalog()
                .await
                .map(|rows| rows.len())
        }
    }
    #[tokio::test]
    async fn required_catalog_failures_are_retried_later_and_only_successes_are_cached() {
        for curve in [true, false] {
            let server = MockServer::builder().start().await;
            let failed = Arc::new(AtomicBool::new(true));
            let calls = Arc::new(AtomicUsize::new(0));
            let (outage, count) = (failed.clone(), calls.clone());
            Mock::given(method("GET"))
                .respond_with(move |_: &Request| {
                    count.fetch_add(1, Ordering::SeqCst);
                    if outage.load(Ordering::SeqCst) {
                        ResponseTemplate::new(500)
                    } else {
                        ResponseTemplate::new(200).set_body_json(catalog(curve))
                    }
                })
                .mount(&server)
                .await;
            let reader = reader(&server.uri());
            assert!(load(&reader, curve).await.is_err());
            assert_eq!(calls.load(Ordering::SeqCst), 3);
            failed.store(false, Ordering::SeqCst);
            assert_eq!(load(&reader, curve).await.unwrap(), 1);
            assert_eq!(load(&reader, curve).await.unwrap(), 1);
            assert_eq!(calls.load(Ordering::SeqCst), 4);
        }
    }
    #[tokio::test]
    async fn required_catalog_overload_uses_shared_retries_before_caching() {
        for curve in [true, false] {
            let server = MockServer::builder().start().await;
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            Mock::given(method("GET"))
                .respond_with(move |_: &Request| {
                    if count.fetch_add(1, Ordering::SeqCst) == 0 {
                        ResponseTemplate::new(503)
                    } else {
                        ResponseTemplate::new(200).set_body_json(catalog(curve))
                    }
                })
                .mount(&server)
                .await;
            let reader = reader(&server.uri());
            assert_eq!(load(&reader, curve).await.unwrap(), 1);
            assert_eq!(load(&reader, curve).await.unwrap(), 1);
            assert_eq!(calls.load(Ordering::SeqCst), 2);
        }
    }
}
