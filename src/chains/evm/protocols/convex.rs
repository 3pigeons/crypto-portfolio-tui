//! Convex pool identity, LP custody and residual reward claims at block B.
use super::{ProtocolPosition, ProtocolRead, address, call, curve::CRV, decode};
use crate::chains::evm::{
    Evm,
    abi::{Call3, ERC20},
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
        function operator() external view returns(address);
        function pid() external view returns(uint256);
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

fn optional(mut call: Call3) -> Call3 {
    call.allowFailure = true;
    call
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

    async fn identify_convex_reward_candidates(
        &self,
        contracts: &[BTreeSet<String>],
        candidates: &mut [BTreeSet<usize>],
        pools: &mut Vec<ConvexPool>,
        block: &Block,
    ) -> Result<()> {
        let unique: BTreeSet<_> = contracts.iter().flatten().cloned().collect();
        let mut calls = Vec::new();
        for contract in &unique {
            calls.push(optional(call(contract, RewardPool::operatorCall {})?));
            calls.push(optional(call(contract, RewardPool::pidCall {})?));
        }
        let mut identified = BTreeMap::new();
        for (contract, values) in unique
            .into_iter()
            .zip(self.multicall(&calls, block).await?.chunks_exact(2))
        {
            if decode::<RewardPool::operatorCall>(&values[0])
                .ok()
                .map(address)
                .as_deref()
                != Some(BOOSTER)
            {
                continue;
            }
            let Ok(pid) = decode::<RewardPool::pidCall>(&values[1]) else {
                continue;
            };
            if pid >= U256::from(5000) {
                continue;
            }
            identified.insert(contract, pid.to::<usize>());
        }
        self.refresh_convex_candidates(pools, &identified.values().copied().collect(), block)
            .await?;
        for (contract, pid) in identified {
            // Convex also operates staking contracts outside its Curve LP
            // pools. Only a canonical poolInfo reward address identifies LP
            // custody; other Staked events must not become portfolio positions.
            if !pools
                .iter()
                .any(|pool| pool.pid == pid && pool.rewards == contract)
            {
                continue;
            }
            for (wallet, owned) in contracts.iter().enumerate() {
                if owned.contains(&contract) {
                    candidates[wallet].insert(pid);
                }
            }
        }
        Ok(())
    }

    pub(super) async fn read_convex(
        &self,
        block: &Block,
        discovery: &mut SessionDiscovery,
        activity: &[WalletActivity],
    ) -> Result<ProtocolRead> {
        let mut pools = discovery.convex_pools.clone();
        let mut candidates = discovery.convex_candidates.clone();
        candidates.resize_with(self.config.wallets.len(), BTreeSet::new);
        for (wallet, candidate) in candidates.iter_mut().enumerate() {
            candidate.extend(&activity[wallet].convex_pids);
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
        self.identify_convex_reward_candidates(
            &discovery.convex_reward_candidates,
            &mut candidates,
            &mut pools,
            block,
        )
        .await?;
        let selected_pids = candidates.iter().flatten().copied().collect();
        self.refresh_convex_candidates(&mut pools, &selected_pids, block)
            .await?;
        let selected: Vec<Vec<usize>> = pools
            .iter()
            .map(|pool| {
                candidates
                    .iter()
                    .enumerate()
                    .filter_map(|(wallet, pids)| pids.contains(&pool.pid).then_some(wallet))
                    .collect()
            })
            .collect();
        let mut next_positions = vec![BTreeSet::new(); self.config.wallets.len()];
        let mut calls = Vec::new();
        for (pid, pool) in pools.iter().enumerate() {
            if selected[pid].is_empty() {
                continue;
            }
            calls.push(call(&pool.rewards, RewardPool::extraRewardsLengthCall {})?);
            for wallet in &selected[pid] {
                let owner = Address::from_str(&self.config.wallets[*wallet].address)?;
                calls.push(call(&pool.deposit, ERC20::balanceOfCall { wallet: owner })?);
                calls.push(call(&pool.rewards, ERC20::balanceOfCall { wallet: owner })?);
                calls.push(call(&pool.rewards, RewardPool::earnedCall { owner })?);
            }
        }
        let mut states = self.multicall(&calls, block).await?.into_iter();
        let mut output = ProtocolRead::default();
        calls.clear();
        let mut new_extras = Vec::new();
        for (pid, pool) in pools.iter_mut().enumerate() {
            output.receipts.insert(pool.deposit.clone());
            output.receipts.insert(pool.rewards.clone());
            if selected[pid].is_empty() {
                continue;
            }
            let count = decode::<RewardPool::extraRewardsLengthCall>(
                &states.next().context("Missing Convex extra reward count")?,
            )?;
            ensure!(
                count <= U256::from(32),
                "Convex extra reward count exceeds bound"
            );
            let count = count.to::<usize>();
            // A cleared reward list no longer earns new rewards. Previously
            // discovered pools still get checked for residual user claims.
            for i in pool.extras.len()..count {
                calls.push(call(
                    &pool.rewards,
                    RewardPool::extraRewardsCall { i: U256::from(i) },
                )?);
                new_extras.push((pid, i));
            }
            for wallet in selected[pid].iter().copied() {
                let deposit = decode::<ERC20::balanceOfCall>(
                    &states.next().context("Missing Convex deposit shares")?,
                )?;
                let staked = decode::<ERC20::balanceOfCall>(
                    &states.next().context("Missing Convex staked shares")?,
                )?;
                let earned = decode::<RewardPool::earnedCall>(
                    &states.next().context("Missing Convex CRV rewards")?,
                )?;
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
                position.ignored = self.filter.ignore.contains(&pool.lp)
                    || self.filter.ignore.contains(&pool.deposit);
                if !position.legs.is_empty() {
                    next_positions[wallet].insert(pool.pid);
                    output.positions.push(position);
                }
                if earned != U256::ZERO {
                    next_positions[wallet].insert(pool.pid);
                    let mut reward = ProtocolPosition::new(
                        wallet,
                        "Convex",
                        format!("{}/CRV", pool.pid),
                        format!("Pool {} · CRV rewards", pool.pid),
                    );
                    reward.add(CRV, earned, "reward");
                    reward.accounts = vec![pool.rewards.clone()];
                    reward.details="Claimable CRV at the snapshot block. CVX that would be minted on claim is excluded until minted; its cliff/cap-dependent amount can change with other claims.".into();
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
                for wallet in selected[pid].iter().copied() {
                    calls.push(call(
                        contract,
                        RewardPool::earnedCall {
                            owner: Address::from_str(&self.config.wallets[wallet].address)?,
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
            next_positions[wallet].insert(pools[pid].pid);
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
        discovery.convex_reward_candidates.clear();
        Ok(output)
    }
}
