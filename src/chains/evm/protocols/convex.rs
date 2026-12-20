//! Convex LP custody and rewards on open positions at the canonical block.
use super::{ProtocolPosition, ProtocolRead, address, call, curve::CRV, decode};
use crate::chains::evm::{
    Evm,
    abi::ERC20,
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
pub const BOOSTER: &str = "0xf403c135812408bfbe8713b5a23a04b3d48aae31";
sol! {
    interface Booster {
        function poolLength() external view returns(uint256);
        function poolInfo(uint256 pid) external view returns(address lptoken,address token,address gauge,address crvRewards,address stash,bool shutdown);
    }
    interface RewardPool {
        function totalSupply() external view returns(uint256);
        function earned(address owner) external view returns(uint256);
        function rewardToken() external view returns(address);
        function extraRewardsLength() external view returns(uint256);
        function extraRewards(uint256 i) external view returns(address);
    }
}
#[derive(Clone)]
pub(crate) struct ConvexPool {
    pub pid: usize,
    pub verified: bool,
    pub lp: String,
    pub deposit: String,
    pub rewards: String,
    pub extras: Vec<(String, Option<String>)>,
}

pub(super) struct ConvexBootstrap {
    pub pools: Vec<ConvexPool>,
    pub stakes: Vec<BTreeMap<usize, U256>>,
}

impl Evm {
    async fn refresh_convex_candidates(
        &self,
        pools: &mut Vec<ConvexPool>,
        selected_pids: &BTreeSet<usize>,
        block: &Block,
    ) -> Result<()> {
        let pending: Vec<_> = selected_pids
            .iter()
            .copied()
            .filter(|pid| !pools.iter().any(|p| p.pid == *pid && p.verified))
            .collect();
        let calls = pending
            .iter()
            .map(|pid| {
                call(
                    BOOSTER,
                    Booster::poolInfoCall {
                        pid: U256::from(*pid),
                    },
                )
            })
            .collect::<Result<Vec<_>>>()?;
        for (pid, result) in pending
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            let value = decode::<Booster::poolInfoCall>(&result)?;
            ensure!(
                [value.lptoken, value.token, value.crvRewards]
                    .iter()
                    .all(|a| *a != Address::ZERO),
                "Invalid Convex pool identity"
            );
            if let Some(pool) = pools.iter_mut().find(|p| p.pid == pid) {
                ensure!(
                    pool.lp == address(value.lptoken)
                        && pool.deposit == address(value.token)
                        && pool.rewards == address(value.crvRewards),
                    "Convex pool identity differs from directory"
                );
                pool.verified = true;
            } else {
                pools.push(ConvexPool {
                    pid,
                    verified: true,
                    lp: address(value.lptoken),
                    deposit: address(value.token),
                    rewards: address(value.crvRewards),
                    extras: Vec::new(),
                });
            }
        }
        Ok(())
    }

    pub(super) async fn bootstrap_convex_stakes(
        &self,
        block: &Block,
    ) -> Result<Option<ConvexBootstrap>> {
        if !self.config.protocols.convex {
            return Ok(None);
        }
        let (length, catalog) = {
            let catalog = self.bootstrap_convex_catalog();
            let length = async {
                let calls = [call(BOOSTER, Booster::poolLengthCall {})?];
                let result = self.multicall(&calls, block).await?;
                let length = decode::<Booster::poolLengthCall>(&result[0])?;
                ensure!(
                    length <= U256::from(5000),
                    "Convex pool count exceeds bound"
                );
                Ok::<_, anyhow::Error>(length.to::<usize>())
            };
            tokio::pin!(catalog, length);
            // The API directory is a hint. The Booster can supply every pool
            // itself, so an HTTP wait must not delay its canonical reads.
            tokio::select! {
                biased;
                listed = &mut catalog => (length.await?, listed.ok()),
                count = &mut length => (count?, None),
            }
        };
        let mut pools = catalog.map(|p| p.as_ref().clone()).unwrap_or_default();
        pools.retain(|pool| pool.pid < length);
        self.refresh_convex_candidates(&mut pools, &(0..length).collect(), block)
            .await?;

        // BaseRewardPool stake is not an ERC-20 holding. Only cold discovery
        // enumerates it. Multiple wallets can share one supply check per pool.
        let active_pools: Vec<_> = if self.config.wallets.len() > 1 {
            let calls = pools
                .iter()
                .map(|pool| call(&pool.rewards, RewardPool::totalSupplyCall {}))
                .collect::<Result<Vec<_>>>()?;
            let supplies = self.multicall(&calls, block).await?;
            let mut active = Vec::new();
            for (pool, result) in pools.iter().zip(supplies) {
                if decode::<RewardPool::totalSupplyCall>(&result)? != U256::ZERO {
                    active.push(pool);
                }
            }
            active
        } else {
            pools.iter().collect()
        };
        let mut calls = Vec::new();
        let mut reads = Vec::new();
        for (wallet, entry) in self.config.wallets.iter().enumerate() {
            let owner = Address::from_str(&entry.address)?;
            for pool in &active_pools {
                calls.push(call(&pool.rewards, ERC20::balanceOfCall { wallet: owner })?);
                reads.push((wallet, pool.pid));
            }
        }
        let mut stakes = vec![BTreeMap::new(); self.config.wallets.len()];
        for ((wallet, pid), result) in reads.into_iter().zip(self.multicall(&calls, block).await?) {
            let staked = decode::<ERC20::balanceOfCall>(&result)?;
            if staked != U256::ZERO {
                stakes[wallet].insert(pid, staked);
            }
        }
        Ok(Some(ConvexBootstrap { pools, stakes }))
    }

    pub(super) async fn read_convex(
        &self,
        block: &Block,
        discovery: &mut SessionDiscovery,
        activity: &[WalletActivity],
        bootstrap_stakes: Option<&[BTreeMap<usize, U256>]>,
    ) -> Result<ProtocolRead> {
        let mut pools = discovery.convex_pools.clone();
        let mut candidates = discovery.convex_candidates.clone();
        candidates.resize_with(self.config.wallets.len(), BTreeSet::new);
        for (wallet, candidate) in candidates.iter_mut().enumerate() {
            candidate.extend(&activity[wallet].convex_pids);
            if let Some(stakes) = bootstrap_stakes {
                candidate.extend(stakes[wallet].keys());
            }
            if let Some(previous) = &discovery.convex_positions {
                candidate.extend(&previous[wallet]);
            }
            for pool in &pools {
                if activity[wallet].contracts.contains(&pool.deposit)
                    || activity[wallet].contracts.contains(&pool.rewards)
                    || pool
                        .extras
                        .iter()
                        .any(|(contract, _)| activity[wallet].contracts.contains(contract))
                {
                    candidate.insert(pool.pid);
                }
            }
        }
        let selected_pids = candidates.iter().flatten().copied().collect();
        self.refresh_convex_candidates(&mut pools, &selected_pids, block)
            .await?;
        let owners = self
            .config
            .wallets
            .iter()
            .map(|wallet| Address::from_str(&wallet.address))
            .collect::<Result<Vec<_>, _>>()?;
        let mut output = ProtocolRead::default();
        let mut next_positions = vec![BTreeSet::new(); owners.len()];
        let mut calls = Vec::new();
        let mut shares = Vec::new();
        for (index, pool) in pools.iter().enumerate() {
            output.receipts.insert(pool.deposit.clone());
            output.receipts.insert(pool.rewards.clone());
            for (wallet, _) in candidates
                .iter()
                .enumerate()
                .filter(|(_, pids)| pids.contains(&pool.pid))
            {
                let owner = owners[wallet];
                calls.push(call(&pool.deposit, ERC20::balanceOfCall { wallet: owner })?);
                if bootstrap_stakes.is_none() {
                    calls.push(call(&pool.rewards, ERC20::balanceOfCall { wallet: owner })?);
                }
                shares.push((index, wallet));
            }
        }
        let states = self.multicall(&calls, block).await?;
        let mut states = states.into_iter();
        let mut funded = vec![Vec::new(); pools.len()];
        for (index, wallet) in shares {
            let pool = &pools[index];
            let deposit = decode::<ERC20::balanceOfCall>(
                &states.next().context("Missing Convex deposit shares")?,
            )?;
            let staked = if let Some(stakes) = bootstrap_stakes {
                stakes[wallet].get(&pool.pid).copied().unwrap_or_default()
            } else {
                decode::<ERC20::balanceOfCall>(
                    &states.next().context("Missing Convex staked shares")?,
                )?
            };
            if deposit == U256::ZERO && staked == U256::ZERO {
                continue;
            }
            let mut position = ProtocolPosition::new(
                wallet,
                "Convex",
                format!("{}/LP", pool.pid),
                format!("Pool {} · Curve LP", pool.pid),
            );
            position.add(&pool.lp, deposit, "deposit");
            position.add(&pool.lp, staked, "staked LP");
            position.accounts = vec![
                BOOSTER.into(),
                pool.deposit.clone(),
                pool.rewards.clone(),
                pool.lp.clone(),
            ];
            position.details = format!(
                "Convex pool {} · deposit-token raw shares {deposit} · reward-pool staked raw shares {staked}. Each is a distinct LP claim. Current underlying Curve balances are expanded at the snapshot block.",
                pool.pid
            );
            position.ignored =
                self.filter.ignore.contains(&pool.lp) || self.filter.ignore.contains(&pool.deposit);
            funded[index].push(wallet);
            next_positions[wallet].insert(pool.pid);
            output.positions.push(position);
        }

        calls.clear();
        for (index, pool) in pools.iter().enumerate() {
            if funded[index].is_empty() {
                continue;
            }
            calls.push(call(&pool.rewards, RewardPool::extraRewardsLengthCall {})?);
            for wallet in &funded[index] {
                calls.push(call(
                    &pool.rewards,
                    RewardPool::earnedCall {
                        owner: owners[*wallet],
                    },
                )?);
            }
        }
        let mut states = self.multicall(&calls, block).await?.into_iter();
        calls.clear();
        let mut new_extras = Vec::new();
        for (index, pool) in pools.iter().enumerate() {
            if funded[index].is_empty() {
                continue;
            }
            let count = decode::<RewardPool::extraRewardsLengthCall>(
                &states.next().context("Missing Convex extra reward count")?,
            )?;
            ensure!(
                count <= U256::from(32),
                "Convex extra reward count exceeds bound"
            );
            // An open position can still claim rewards from a previously listed contract.
            for i in pool.extras.len()..count.to::<usize>() {
                calls.push(call(
                    &pool.rewards,
                    RewardPool::extraRewardsCall { i: U256::from(i) },
                )?);
                new_extras.push((index, i));
            }
            for wallet in funded[index].iter().copied() {
                let earned = decode::<RewardPool::earnedCall>(
                    &states.next().context("Missing Convex CRV rewards")?,
                )?;
                if earned != U256::ZERO {
                    let mut reward = ProtocolPosition::new(
                        wallet,
                        "Convex",
                        format!("{}/CRV", pool.pid),
                        format!("Pool {} · CRV rewards", pool.pid),
                    );
                    reward.add(CRV, earned, "reward");
                    reward.accounts = vec![pool.rewards.clone()];
                    reward.details = "Claimable CRV at the snapshot block. CVX that would be minted on claim is excluded until minted; its cliff/cap-dependent amount can change with other claims.".into();
                    output.positions.push(reward);
                }
            }
        }
        let mut contracts = Vec::new();
        for ((pid, i), result) in new_extras
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            let contract = decode::<RewardPool::extraRewardsCall>(&result)?;
            ensure!(contract != Address::ZERO, "Zero Convex extra reward pool");
            contracts.push((pid, i, address(contract)));
        }
        for (pid, i, contract) in contracts {
            ensure!(
                i == pools[pid].extras.len(),
                "Invalid Convex extra reward index"
            );
            pools[pid].extras.push((contract, None));
        }
        let mut calls = Vec::new();
        let mut queries = Vec::new();
        for (pid, pool) in pools.iter().enumerate() {
            for (i, (contract, token)) in pool.extras.iter().enumerate() {
                for wallet in funded[pid].iter().copied() {
                    calls.push(call(
                        contract,
                        RewardPool::earnedCall {
                            owner: owners[wallet],
                        },
                    )?);
                    queries.push((wallet, pid, i, contract.clone(), token.clone()));
                }
            }
        }
        let mut funded_rewards = Vec::new();
        let mut missing_tokens = BTreeSet::new();
        for ((wallet, pid, i, contract, token), result) in queries
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            let amount = decode::<RewardPool::earnedCall>(&result)?;
            if amount != U256::ZERO {
                if token.is_none() {
                    missing_tokens.insert((pid, i));
                }
                funded_rewards.push((wallet, pid, i, contract, amount));
            }
        }
        // Empty rewards need no symbol/mint identity lookup. Keep checking
        // earned() even after principal is withdrawn, to preserve residuals.
        let calls = missing_tokens
            .iter()
            .map(|(pid, i)| call(&pools[*pid].extras[*i].0, RewardPool::rewardTokenCall {}))
            .collect::<Result<Vec<_>>>()?;
        for ((pid, i), result) in missing_tokens
            .into_iter()
            .zip(self.multicall(&calls, block).await?)
        {
            let token = decode::<RewardPool::rewardTokenCall>(&result)?;
            ensure!(token != Address::ZERO, "Zero Convex extra reward token");
            pools[pid].extras[i].1 = Some(address(token));
        }
        for (wallet, pid, i, contract, amount) in funded_rewards {
            let mut reward = ProtocolPosition::new(
                wallet,
                "Convex",
                format!("{}/extra/{i}", pools[pid].pid),
                format!("Pool {} · extra rewards", pools[pid].pid),
            );
            reward.add(
                pools[pid].extras[i]
                    .1
                    .clone()
                    .context("Missing funded Convex reward identity")?,
                amount,
                "reward",
            );
            reward.accounts = vec![contract];
            output.positions.push(reward);
        }
        discovery.convex_pools = pools;
        discovery.convex_positions = Some(next_positions);
        discovery.convex_candidates.clear();
        Ok(output)
    }
}
