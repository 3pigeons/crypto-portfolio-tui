//! GMX v2 GM pool shares and GLV vault shares. The canonical directories identify
//! receipts; wallet shares, held-pool identities and Reader NAV all use block B.
//! V1, perpetuals, external farm custody and pending requests are outside scope.
pub mod abi;
mod catalog;
mod prices;
pub(crate) use catalog::Catalog;

use self::{
    abi::{GlvInfo, GlvReader, Market, Reader},
    prices::{OraclePrices, reference_price},
};
use super::{ProtocolPosition, ProtocolRead, address, call, decode};
use crate::chains::evm::{
    Evm, abi::ERC20, bootstrap::Registry, network::Network, reconciliation::SessionDiscovery,
    rpc::Block,
};
use alloy_primitives::{Address, B256, U256, keccak256};
use alloy_sol_types::SolValue;
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

// https://github.com/gmx-io/gmx-interface/blob/master/sdk/src/configs/contracts.ts
// https://docs.gmx.io/docs/api/contracts/addresses/ (checked 2026-11-02).
#[derive(Clone, Copy)]
pub struct Deployment {
    pub data_store: &'static str,
    pub reader: &'static str,
    pub glv_reader: &'static str,
}
pub fn deployment(network: Network) -> Option<Deployment> {
    match network {
        Network::Arbitrum => Some(Deployment {
            data_store: "0xfd70de6b91282d8017aa4e741e9ae325cab992d8",
            reader: "0xfa26cbb46e2614609406de08ca1dc7f70a684184",
            glv_reader: "0x85fcbd684d08053f1efab302dcb04f22e20e65b1",
        }),
        Network::Avalanche => Some(Deployment {
            data_store: "0x2f0b22339414aded7d5f06f9d604c7ff5b2fe3f6",
            reader: "0xa34320a507493c71fe35e982e496f7c5d1a7fa02",
            glv_reader: "0x321eb66dd95ad33715ee615aab8dac6394e7b3f9",
        }),
        _ => None,
    }
}

/// GMX Keys use keccak256(abi.encode(string)), not packed string bytes.
pub fn key(name: &str) -> B256 {
    keccak256(name.to_string().abi_encode())
}

struct Holding {
    wallet: usize,
    token: Address,
    raw: U256,
    glv: bool,
}
struct Valuation {
    token: String,
    timestamp: u64,
    glv: bool,
}

impl Evm {
    pub(super) async fn read_gmx_pools(
        &self,
        block: &Block,
        registry: &mut Registry,
        discovery: &mut SessionDiscovery,
    ) -> Result<ProtocolRead> {
        let deployment = deployment(self.network).context("GMX has no deployment on this chain")?;
        let data_store = Address::from_str(deployment.data_store)?;
        let catalog = self
            .refresh_gmx_catalog(deployment, block, discovery)
            .await?;
        let mut result = ProtocolRead::default();
        let mut tokens = Vec::new();
        for market in &catalog.markets {
            tokens.push((market.marketToken, false));
        }
        for glv in &catalog.glvs {
            tokens.push((glv.glvToken, true));
        }
        for (token, _) in &tokens {
            result.receipts.insert(address(*token));
        }
        let mut calls = Vec::new();
        for wallet in &self.config.wallets {
            for (token, _) in &tokens {
                calls.push(call(
                    &address(*token),
                    ERC20::balanceOfCall {
                        wallet: Address::from_str(&wallet.address)?,
                    },
                )?);
            }
        }
        let balances = self.multicall(&calls, block).await?;
        let mut holdings = Vec::new();
        let mut counts = vec![0; self.config.wallets.len()];
        for (i, row) in balances.iter().enumerate() {
            let raw = decode::<ERC20::balanceOfCall>(row)?;
            if raw == U256::ZERO {
                continue;
            }
            let wallet = i / tokens.len();
            counts[wallet] += 1;
            ensure!(
                counts[wallet] <= self.config.protocols.max_positions_per_wallet,
                "Too many held GMX pools"
            );
            let (token, glv) = tokens[i % tokens.len()];
            holdings.push(Holding {
                wallet,
                token,
                raw,
                glv,
            });
        }
        if holdings.is_empty() {
            return Ok(result);
        }

        // Fetch oracle inputs on their own HTTP service while the canonical RPC
        // reads current GLV composition. Neither source supplies wallet balances.
        let glv_tokens: BTreeSet<_> = holdings.iter().filter(|h| h.glv).map(|h| h.token).collect();
        let glv_calls = glv_tokens
            .iter()
            .map(|token| {
                call(
                    deployment.glv_reader,
                    GlvReader::getGlvInfoCall {
                        dataStore: data_store,
                        glv: *token,
                    },
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let oracle = async {
            let value = self
                .http
                .json(self.http.client.get(format!(
                    "{}/prices/tickers",
                    self.config.protocols.gmx_oracle_url.trim_end_matches('/')
                )))
                .await?;
            OraclePrices::parse(
                &value,
                jiff::Timestamp::now().as_second() as u64,
                self.config.prices.max_price_age_seconds,
            )
        };
        let (glv_rows, quotes) = crate::scheduling::settle(
            ("GLV contract reads", self.multicall(&glv_calls, block)),
            ("GMX oracle quotes", oracle),
        )
        .await;
        let mut glvs = BTreeMap::<Address, GlvInfo>::new();
        for (token, row) in glv_tokens.into_iter().zip(glv_rows?) {
            let info = decode::<GlvReader::getGlvInfoCall>(&row)?;
            let expected = catalog
                .glvs
                .iter()
                .find(|g| g.glvToken == token)
                .context("GMX GLV missing from directory")?;
            ensure!(info.glv == *expected, "GMX GLV identity changed");
            ensure!(info.markets.len() <= 1000, "GMX GLV market list too large");
            ensure!(
                info.markets.iter().collect::<BTreeSet<_>>().len() == info.markets.len(),
                "Duplicate GMX GLV market"
            );
            glvs.insert(token, info);
        }
        let mut market_ids: BTreeSet<_> = holdings
            .iter()
            .filter(|h| !h.glv)
            .map(|h| h.token)
            .collect();
        market_ids.extend(glvs.values().flat_map(|g| g.markets.iter().copied()));
        let market_calls = market_ids
            .iter()
            .map(|token| {
                call(
                    deployment.reader,
                    Reader::getMarketCall {
                        dataStore: data_store,
                        key: *token,
                    },
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let market_rows = self.multicall(&market_calls, block).await?;
        let mut markets = BTreeMap::<Address, Market>::new();
        for (id, row) in market_ids.iter().zip(market_rows) {
            let market = decode::<Reader::getMarketCall>(&row)?;
            let expected = catalog
                .markets
                .iter()
                .find(|m| m.marketToken == *id)
                .context("GMX GLV references unknown market")?;
            ensure!(market == *expected, "GMX market identity changed");
            markets.insert(*id, market);
        }
        let mut nav_calls = Vec::new();
        let mut valuations = Vec::new();
        let mut scheduled_tokens = BTreeSet::new();
        for holding in holdings {
            let token = address(holding.token);
            let (long, short) = if holding.glv {
                let info = &glvs[&holding.token];
                for id in &info.markets {
                    let market = &markets[id];
                    ensure!(
                        market.longToken == info.glv.longToken
                            && market.shortToken == info.glv.shortToken,
                        "GMX GLV underlying token mismatch"
                    );
                }
                (info.glv.longToken, info.glv.shortToken)
            } else {
                let market = &markets[&holding.token];
                (market.longToken, market.shortToken)
            };
            let label = |token: Address| {
                registry
                    .tokens
                    .get(&address(token))
                    .map(|t| t.symbol.clone())
                    .or_else(|| quotes.as_ref().ok()?.0.get(&token)?.symbol.clone())
                    .unwrap_or_else(|| format!("{}…", &address(token)[..8]))
            };
            let symbol = if holding.glv {
                format!("GLV {}/{}", label(long), label(short))
            } else {
                let index = markets[&holding.token].indexToken;
                let name = if index == Address::ZERO {
                    "Swap".into()
                } else {
                    label(index)
                };
                format!("GM {name} [{}/{}]", label(long), label(short))
            };
            registry.recognize(&token, &symbol, true);
            let mut position = ProtocolPosition::new(holding.wallet, "GMX v2", &token, &symbol);
            position.accounts = vec![
                token.clone(),
                deployment.data_store.into(),
                if holding.glv {
                    deployment.glv_reader
                } else {
                    deployment.reader
                }
                .into(),
            ];
            position.add(&token, holding.raw, "deposit");
            position.ignored = self.filter.ignore.contains(&token);
            position.details = format!(
                "{} wallet shares · raw {} · block {}\nGMX Reader lower-bound NAV, including capped trader PnL and accrued pool fees. Oracle inputs are reference prices fetched separately; no GLV underlying shares are counted again.\nV1, perpetuals, external staking/farm custody, incentives and pending deposit/withdrawal/shift requests are excluded.",
                symbol, holding.raw, block.number
            );
            let valuation = (|| -> Result<_> {
                let quotes = quotes
                    .as_ref()
                    .map_err(|e| anyhow::anyhow!("GMX oracle unavailable: {e:#}"))?;
                let mut inputs = vec![long, short];
                let mut nav_call = if holding.glv {
                    let info = &glvs[&holding.token];
                    inputs.extend(info.markets.iter().map(|id| markets[id].indexToken));
                    call(
                        deployment.glv_reader,
                        GlvReader::getGlvTokenPriceCall {
                            dataStore: data_store,
                            marketAddresses: info.markets.clone(),
                            indexTokenPrices: info
                                .markets
                                .iter()
                                .map(|id| quotes.get(markets[id].indexToken))
                                .collect::<Result<Vec<_>>>()?,
                            longTokenPrice: quotes.get(long)?,
                            shortTokenPrice: quotes.get(short)?,
                            glv: holding.token,
                            maximize: false,
                        },
                    )?
                } else {
                    let market = &markets[&holding.token];
                    inputs.push(market.indexToken);
                    call(
                        deployment.reader,
                        Reader::getMarketTokenPriceCall {
                            dataStore: data_store,
                            market: market.clone(),
                            indexTokenPrice: quotes.get(market.indexToken)?,
                            longTokenPrice: quotes.get(long)?,
                            shortTokenPrice: quotes.get(short)?,
                            pnlFactorType: key("MAX_PNL_FACTOR_FOR_TRADERS"),
                            maximize: false,
                        },
                    )?
                };
                nav_call.allowFailure = true;
                Ok((nav_call, quotes.oldest(&inputs)?))
            })();
            match valuation {
                Ok((call, timestamp)) => {
                    if scheduled_tokens.insert(token.clone()) {
                        valuations.push(Valuation {
                            token,
                            timestamp,
                            glv: holding.glv,
                        });
                        nav_calls.push(call);
                    }
                }
                Err(error) => position.valuation_error = Some(format!("{error:#}")),
            }
            result.positions.push(position);
        }
        let nav_rows = self.multicall(&nav_calls, block).await?;
        for (valuation, row) in valuations.into_iter().zip(nav_rows) {
            let price = (|| -> Result<_> {
                let raw = if valuation.glv {
                    decode::<GlvReader::getGlvTokenPriceCall>(&row)?.price
                } else {
                    let raw = decode::<Reader::getMarketTokenPriceCall>(&row)?.price;
                    ensure!(!raw.is_negative(), "GMX pool has negative NAV");
                    raw.into_raw()
                };
                reference_price(raw, valuation.timestamp)
            })();
            match price {
                Ok(price) => {
                    result.prices.insert(valuation.token, price);
                }
                Err(error) => {
                    for position in result
                        .positions
                        .iter_mut()
                        .filter(|p| p.id == valuation.token)
                    {
                        position.valuation_error = Some(format!("GMX NAV unavailable: {error:#}"));
                    }
                }
            }
        }
        Ok(result)
    }
}
