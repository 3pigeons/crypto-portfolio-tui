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
use anyhow::{Result, ensure};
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
        function claimable_tokens(address owner) external returns(uint256);
        function reward_count() external view returns(uint256);
        function reward_tokens(uint256 i) external view returns(address);
        function claimable_reward(address owner,address token) external view returns(uint256);
    }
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
        let directory: BTreeMap<_, _> = pools
            .iter()
            .filter_map(|p| p.gauge.as_ref().map(|g| (g, p)))
            .collect();
        let wallets = self
            .config
            .wallets
            .iter()
            .map(|wallet| Address::from_str(&wallet.address))
            .collect::<Result<Vec<_>, _>>()?;
        let cold = discovery.curve_positions.is_none();
        let mut gauges = Vec::new();
        calls.clear();
        for (gauge, pool) in directory {
            for (wallet, owner) in wallets.iter().copied().enumerate() {
                let relevant = discovery
                    .curve_candidates
                    .get(wallet)
                    .is_some_and(|c| c.contains(gauge))
                    || inventory[wallet].contains(gauge)
                    || activity[wallet].contracts.contains(gauge)
                    || discovery
                        .curve_positions
                        .as_ref()
                        .is_some_and(|positions| positions[wallet].contains(gauge));
                if relevant {
                    calls.push(optional(call(
                        gauge,
                        ERC20::balanceOfCall { wallet: owner },
                    )?));
                    gauges.push((wallet, gauge, pool));
                }
            }
        }

        let mut next_positions = vec![BTreeSet::new(); wallets.len()];
        let mut funded = BTreeMap::new();
        for ((wallet, gauge, pool), state) in
            gauges.into_iter().zip(self.multicall(&calls, block).await?)
        {
            output.receipts.insert(gauge.clone());
            let shares = match decode::<ERC20::balanceOfCall>(&state) {
                Ok(shares) => shares,
                Err(_) => {
                    ensure!(cold, "Curve gauge balance read failed at {gauge}");
                    next_positions[wallet].insert(gauge.clone());
                    output.notices.push(format!("Curve gauge balance coverage unknown for wallet {} at {gauge}; retried next refresh", self.config.wallets[wallet].address));
                    continue;
                }
            };
            if shares == U256::ZERO {
                continue;
            }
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
                self.filter.ignore.contains(&pool.lp) || self.filter.ignore.contains(gauge);
            output.receipts.insert(pool.lp.clone());
            output.positions.push(position);
            next_positions[wallet].insert(gauge.clone());
            funded
                .entry(gauge)
                .or_insert_with(Vec::new)
                .push((wallet, pool));
        }

        // Simulate gauge checkpoints with eth_call for open positions.
        let mut primary = Vec::new();
        calls.clear();
        for (gauge, positions) in &funded {
            for (wallet, pool) in positions {
                calls.push(call(
                    gauge,
                    Gauge::claimable_tokensCall {
                        owner: wallets[*wallet],
                    },
                )?);
                primary.push((*wallet, *gauge, *pool));
            }
        }
        for gauge in funded.keys() {
            calls.push(optional(call(gauge, Gauge::reward_countCall {})?));
        }
        let states = self.multicall(&calls, block).await?;
        let (claims, counts) = states.split_at(primary.len());
        for ((wallet, gauge, pool), state) in primary.into_iter().zip(claims) {
            let amount = decode::<Gauge::claimable_tokensCall>(state)?;
            if amount != U256::ZERO {
                let mut reward = ProtocolPosition::new(
                    wallet,
                    "Curve",
                    format!("{gauge}/CRV"),
                    format!("{} · CRV rewards", pool.name),
                );
                reward.add(CRV, amount, "reward");
                reward.accounts = vec![gauge.clone()];
                output.positions.push(reward);
            }
        }

        let mut tokens = Vec::new();
        calls.clear();
        for (gauge, state) in funded.keys().zip(counts) {
            let count = decode::<Gauge::reward_countCall>(state).unwrap_or_default();
            ensure!(
                count <= U256::from(32),
                "Curve gauge has too many reward tokens"
            );
            for i in 0..count.to::<usize>() {
                calls.push(call(gauge, Gauge::reward_tokensCall { i: U256::from(i) })?);
                tokens.push((*gauge, i));
            }
        }
        let states = self.multicall(&calls, block).await?;
        let mut extra = Vec::new();
        calls.clear();
        for ((gauge, i), state) in tokens.into_iter().zip(states) {
            let token = decode::<Gauge::reward_tokensCall>(&state)?;
            ensure!(token != Address::ZERO, "Zero Curve gauge reward token");
            for (wallet, _) in &funded[gauge] {
                calls.push(call(
                    gauge,
                    Gauge::claimable_rewardCall {
                        owner: wallets[*wallet],
                        token,
                    },
                )?);
                extra.push((*wallet, gauge, i, token));
            }
        }
        for ((wallet, gauge, i, token), state) in
            extra.into_iter().zip(self.multicall(&calls, block).await?)
        {
            let amount = decode::<Gauge::claimable_rewardCall>(&state)?;
            if amount != U256::ZERO {
                let mut reward = ProtocolPosition::new(
                    wallet,
                    "Curve",
                    format!("{gauge}/extra/{i}"),
                    "Gauge rewards",
                );
                reward.add(address(token), amount, "reward");
                reward.accounts = vec![gauge.clone()];
                output.positions.push(reward);
            }
        }

        discovery.curve_positions = Some(next_positions);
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
