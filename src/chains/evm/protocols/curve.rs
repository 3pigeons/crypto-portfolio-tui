//! Curve wallet/gauge LP shares and claimable rewards. Pool and reward
//! identities may be cached; balances and proportional claims always use B.
use super::{
    ProtocolPosition, ProtocolRead, address, call, decode, discovery::CurvePool, math::mul_div,
};
use crate::chains::evm::{
    Evm,
    abi::{Call3, CallResult, ERC20, NATIVE_CURRENCY},
    bootstrap::Registry,
    reconciliation::{SessionDiscovery, WalletActivity},
    rpc::Block,
};
use alloy_primitives::{Address, U256};
use alloy_sol_types::sol;
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

pub const CRV: &str = "0xd533a949740bb3306d119cc777fa900ba034cd52";
sol! {
    interface Pool {
        function totalSupply() external view returns(uint256);
        function coins(uint256 i) external view returns(address);
        function balances(uint256 i) external view returns(uint256);
    }
    interface LegacyPool {
        function coins(int128 i) external view returns(address);
        function balances(int128 i) external view returns(uint256);
    }
    interface Gauge {
        function integrate_fraction(address owner) external view returns(uint256);
        function minter() external view returns(address);
        function claimable_tokens(address owner) external returns(uint256);
        function reward_count() external view returns(uint256);
        function reward_tokens(uint256 i) external view returns(address);
        function claimable_reward(address owner,address token) external view returns(uint256);
    }
    interface Minter { function minted(address owner,address gauge) external view returns(uint256); }

}

fn optional(mut call: Call3) -> Call3 {
    call.allowFailure = true;
    call
}
fn choose<T: alloy_sol_types::SolCall>(a: &CallResult, b: &CallResult) -> Result<T::Return> {
    if a.success {
        decode::<T>(a)
    } else {
        decode::<T>(b)
    }
}

impl Evm {
    pub(super) async fn read_curve(
        &self,
        pools: &[CurvePool],
        inventory: &[BTreeSet<String>],
        block: &Block,
        discovery: &mut SessionDiscovery,
        activity: &[WalletActivity],
    ) -> Result<ProtocolRead> {
        let mut calls = Vec::new();
        let mut queries = Vec::new();
        for (wallet, tokens) in inventory.iter().enumerate() {
            for pool in pools {
                if !tokens.contains(&pool.lp)
                    && !pool.gauge.as_ref().is_some_and(|g| tokens.contains(g))
                    && !activity[wallet].contracts.contains(&pool.lp)
                    && !pool
                        .gauge
                        .as_ref()
                        .is_some_and(|g| activity[wallet].contracts.contains(g))
                {
                    continue;
                }
                calls.push(call(
                    &pool.lp,
                    ERC20::balanceOfCall {
                        wallet: Address::from_str(&self.config.wallets[wallet].address)?,
                    },
                )?);
                queries.push((wallet, pool, pool.lp.clone(), "wallet LP"));
            }
        }
        let mut output = ProtocolRead::default();
        for ((wallet, pool, contract, kind), result) in queries
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            let shares = decode::<ERC20::balanceOfCall>(&result)?;
            output.receipts.insert(contract.clone());
            output.receipts.insert(pool.lp.clone());
            if shares == U256::ZERO {
                if let Some(receipts) = discovery.receipts.as_mut() {
                    receipts.forget_empty(wallet, &contract);
                }
                continue;
            }
            let mut position = ProtocolPosition::new(
                wallet,
                "Curve",
                format!("{contract}/{kind}"),
                format!("{} · {kind}", pool.name),
            );
            position.add(&pool.lp, shares, "principal");
            position.accounts = vec![contract.clone(), pool.pool.clone()];
            position.details = format!(
                "Curve {kind} · raw LP shares {shares}. Proportional pool balances are read at the snapshot block; metapool LPs are expanded recursively. Receipt identities come from the session catalog and current transfers; quantities come from the pinned block."
            );
            position.ignored =
                self.filter.ignore.contains(&pool.lp) || self.filter.ignore.contains(&contract);
            output.positions.push(position);
        }
        // Gauge CRV checkpoints are simulated inside eth_call; no transaction
        // is submitted and only the returned quantity is retained.
        calls.clear();
        let directory: BTreeMap<_, _> = pools
            .iter()
            .filter_map(|p| p.gauge.as_ref().map(|g| (g.clone(), p)))
            .collect();
        let mut gauges = Vec::new();
        let cold = discovery.curve_claims.is_none();
        for (gauge, pool) in &directory {
            for wallet in 0..self.config.wallets.len() {
                let relevant = discovery
                    .curve_candidates
                    .get(wallet)
                    .is_some_and(|c| c.contains(gauge))
                    || inventory[wallet].contains(gauge)
                    || activity[wallet].contracts.contains(gauge)
                    || discovery
                        .curve_claims
                        .as_ref()
                        .is_some_and(|claims| claims[wallet].contains(gauge));
                if relevant {
                    gauges.push((wallet, gauge.clone(), pool.name.clone()));
                }
            }
        }
        for (wallet, gauge, _) in &gauges {
            calls.push(optional(call(
                gauge,
                Gauge::integrate_fractionCall {
                    owner: Address::from_str(&self.config.wallets[*wallet].address)?,
                },
            )?));
            calls.push(optional(call(
                gauge,
                ERC20::balanceOfCall {
                    wallet: Address::from_str(&self.config.wallets[*wallet].address)?,
                },
            )?));
            calls.push(optional(call(gauge, Gauge::reward_countCall {})?));
        }
        let states = self.multicall(&calls, block).await?;
        let mut extras = Vec::new();
        let mut primary_calls = Vec::new();
        let mut primary_queries = Vec::new();
        let mut minter_queries = Vec::new();
        let mut minter_calls = Vec::new();
        let mut unknown_gauges = vec![BTreeSet::new(); self.config.wallets.len()];
        calls.clear();
        for ((wallet, gauge, name), values) in gauges.into_iter().zip(states.chunks_exact(3)) {
            let owner = Address::from_str(&self.config.wallets[wallet].address)?;
            let pool = directory[&gauge];
            let shares = match decode::<ERC20::balanceOfCall>(&values[1]) {
                Ok(shares) => shares,
                Err(_) => {
                    ensure!(cold, "Curve gauge balance read failed at {gauge}");
                    unknown_gauges[wallet].insert(gauge.clone());
                    output.notices.push(format!("Curve gauge balance coverage unknown for wallet {} at {gauge}; retried next refresh", self.config.wallets[wallet].address));
                    U256::ZERO
                }
            };
            output.receipts.insert(gauge.clone());
            if shares != U256::ZERO {
                let mut position = ProtocolPosition::new(
                    wallet,
                    "Curve",
                    format!("{gauge}/gauge LP"),
                    format!("{} · gauge LP", pool.name),
                );
                position.add(&pool.lp, shares, "principal");
                position.accounts = vec![gauge.clone(), pool.pool.clone()];
                position.details = format!(
                    "Curve gauge LP · raw shares {shares}. Principal and rewards read at the same pinned block; underlying pool balances expanded recursively."
                );
                position.ignored =
                    self.filter.ignore.contains(&pool.lp) || self.filter.ignore.contains(&gauge);
                output.receipts.insert(pool.lp.clone());
                output.positions.push(position);
            }
            if shares != U256::ZERO {
                primary_calls.push(call(&gauge, Gauge::claimable_tokensCall { owner })?);
                primary_queries.push((wallet, gauge.clone(), name, None));
            } else if let Ok(fraction) = decode::<Gauge::integrate_fractionCall>(&values[0])
                && fraction != U256::ZERO
            {
                minter_calls.push(call(&gauge, Gauge::minterCall {})?);
                minter_queries.push((wallet, gauge.clone(), name, fraction));
            }
            let count = decode::<Gauge::reward_countCall>(&values[2]).unwrap_or_default();
            ensure!(
                count <= U256::from(32),
                "Curve gauge has too many reward tokens"
            );
            for i in 0..count.to::<usize>() {
                calls.push(call(&gauge, Gauge::reward_tokensCall { i: U256::from(i) })?);
                extras.push((wallet, gauge.clone(), i));
            }
        }
        // Minter identity is only needed for a nonzero residual CRV integral.
        // Querying it for every empty gauge wasted an entire bootstrap sweep.
        for ((wallet, gauge, name, fraction), result) in minter_queries
            .into_iter()
            .zip(self.multicall(&minter_calls, block).await?)
        {
            let minter = decode::<Gauge::minterCall>(&result)?;
            ensure!(
                minter != Address::ZERO,
                "Curve residual CRV claim has zero minter"
            );
            primary_calls.push(call(
                &address(minter),
                Minter::mintedCall {
                    owner: Address::from_str(&self.config.wallets[wallet].address)?,
                    gauge: Address::from_str(&gauge)?,
                },
            )?);
            primary_queries.push((wallet, gauge, name, Some(fraction)));
        }
        for ((wallet, gauge, name, fraction), result) in primary_queries
            .into_iter()
            .zip(self.multicall(&primary_calls, block).await?)
        {
            let quantity = decode::<Gauge::claimable_tokensCall>(&result)?;
            let earned = if let Some(fraction) = fraction {
                fraction
                    .checked_sub(quantity)
                    .context("Curve minted CRV exceeds accrued integral")?
            } else {
                quantity
            };
            if earned != U256::ZERO {
                let mut reward = ProtocolPosition::new(
                    wallet,
                    "Curve",
                    format!("{gauge}/CRV"),
                    format!("{name} · CRV rewards"),
                );
                reward.add(CRV, earned, "reward");
                reward.accounts = vec![gauge];
                output.positions.push(reward);
            }
        }
        let mut tokens = Vec::new();
        for ((wallet, gauge, i), result) in
            extras.into_iter().zip(self.multicall(&calls, block).await?)
        {
            let token = decode::<Gauge::reward_tokensCall>(&result)?;
            ensure!(token != Address::ZERO, "Zero Curve gauge reward token");
            tokens.push((wallet, gauge, i, token));
        }
        let calls = tokens
            .iter()
            .map(|(wallet, gauge, _, token)| {
                call(
                    gauge,
                    Gauge::claimable_rewardCall {
                        owner: Address::from_str(&self.config.wallets[*wallet].address)?,
                        token: *token,
                    },
                )
            })
            .collect::<Result<Vec<_>>>()?;
        for ((wallet, gauge, i, token), result) in
            tokens.into_iter().zip(self.multicall(&calls, block).await?)
        {
            let earned = decode::<Gauge::claimable_rewardCall>(&result)?;
            if earned != U256::ZERO {
                let mut reward = ProtocolPosition::new(
                    wallet,
                    "Curve",
                    format!("{gauge}/extra/{i}"),
                    "Gauge rewards",
                );
                reward.add(address(token), earned, "reward");
                reward.accounts = vec![gauge];
                output.positions.push(reward);
            }
        }
        let gauge_addresses: BTreeSet<_> = pools.iter().filter_map(|p| p.gauge.as_ref()).collect();
        let mut claims = unknown_gauges;
        for position in &output.positions {
            for account in &position.accounts {
                if gauge_addresses.contains(account) {
                    claims[position.wallet].insert(account.clone());
                }
            }
        }
        discovery.curve_claims = Some(claims);
        discovery.curve_candidates.clear();
        Ok(output)
    }

    pub(super) async fn expand_curve_legs(
        &self,
        read: &mut ProtocolRead,
        pools: &[CurvePool],
        registry: &mut Registry,
        block: &Block,
    ) -> Result<()> {
        let directory: BTreeMap<_, _> = pools.iter().map(|p| (p.lp.clone(), p)).collect();
        let mut states = BTreeMap::new();
        for _ in 0..8 {
            let requested: BTreeSet<_> = read
                .positions
                .iter()
                .flat_map(|p| &p.legs)
                .filter(|leg| directory.contains_key(&leg.mint))
                .map(|leg| leg.mint.clone())
                .collect();
            if requested.is_empty() {
                return Ok(());
            }
            let missing: Vec<_> = requested
                .into_iter()
                .filter(|lp| !states.contains_key(lp))
                .collect();
            let mut calls = Vec::new();
            for lp in &missing {
                let pool = directory[lp];
                calls.push(call(lp, Pool::totalSupplyCall {})?);
                for i in 0..pool.coins.len() {
                    calls.push(optional(call(
                        &pool.pool,
                        Pool::coinsCall { i: U256::from(i) },
                    )?));
                    calls.push(optional(call(
                        &pool.pool,
                        LegacyPool::coinsCall { i: i as i128 },
                    )?));
                    calls.push(optional(call(
                        &pool.pool,
                        Pool::balancesCall { i: U256::from(i) },
                    )?));
                    calls.push(optional(call(
                        &pool.pool,
                        LegacyPool::balancesCall { i: i as i128 },
                    )?));
                }
            }
            let results = self.multicall(&calls, block).await?;
            let mut offset = 0;
            for lp in missing {
                let pool = directory[&lp];
                let supply = decode::<Pool::totalSupplyCall>(&results[offset])?;
                offset += 1;
                ensure!(supply != U256::ZERO, "Curve LP has no supply");
                let mut coins = Vec::new();
                for expected in &pool.coins {
                    let coin = address(choose::<Pool::coinsCall>(
                        &results[offset],
                        &results[offset + 1],
                    )?);
                    let balance =
                        choose::<Pool::balancesCall>(&results[offset + 2], &results[offset + 3])?;
                    offset += 4;
                    ensure!(
                        &coin == expected,
                        "Curve pool coin identity differs from directory"
                    );
                    if coin != NATIVE_CURRENCY {
                        registry.recognize(&coin, "Curve underlying", false);
                    }
                    coins.push((coin, balance));
                }
                states.insert(lp, (supply, coins));
            }
            for position in &mut read.positions {
                let mut expanded = Vec::new();
                for leg in std::mem::take(&mut position.legs) {
                    if let Some((supply, coins)) = states.get(&leg.mint) {
                        ensure!(leg.amount <= *supply, "Curve claim exceeds LP supply");
                        for (mint, balance) in coins {
                            let amount =
                                mul_div(leg.amount, *balance, *supply, leg.kind == "debt")?;
                            if amount != U256::ZERO {
                                expanded.push(super::Leg {
                                    mint: mint.clone(),
                                    amount,
                                    kind: leg.kind,
                                });
                            }
                        }
                        position.accounts.push(directory[&leg.mint].pool.clone());
                    } else {
                        expanded.push(leg);
                    }
                }
                position.legs = expanded;
            }
        }
        ensure!(
            !read
                .positions
                .iter()
                .flat_map(|p| &p.legs)
                .any(|leg| directory.contains_key(&leg.mint)),
            "Curve metapool nesting exceeds eight layers"
        );
        Ok(())
    }
}
