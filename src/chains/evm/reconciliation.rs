//! Recurring wallet activity discovers identities; quantities always come from
//! fresh, hash-pinned protocol reads. The caller commits this state atomically
//! with the snapshot, so failed reads cannot advance the discovery checkpoint.
mod query_logs;
mod standard_logs;

#[cfg(test)]
mod tests;

use super::{
    Evm,
    protocols::{convex::ConvexPool, discovery::ReceiptInventory},
    rpc::{Block, quantity},
};
use alloy_primitives::{Address, B256, U256, keccak256};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
    sync::atomic::Ordering,
};

const MAX_CATCH_UP_BLOCKS: u64 = 10_000;
const MAX_SINGLE_BLOCK_CATCH_UP: u64 = 64;
const TRANSFER: &str = "Transfer(address,address,uint256)";
const OWNER_EVENTS: &[&str] = &[
    TRANSFER,
    "Staked(address,uint256)",
    "Withdrawn(address,uint256)",
    "RewardPaid(address,uint256)",
    "Deposit(address,uint256)",
    "Deposited(address,uint256,uint256)",
    "Withdraw(address,uint256)",
];

#[derive(Clone, Copy, Default)]
enum LogMode {
    #[default]
    Ranges,
    SingleBlock,
}

#[derive(Clone)]
struct Checkpoint {
    number: u64,
    hash: B256,
}

#[derive(Clone, Default)]
pub(crate) struct SessionDiscovery {
    pub gmx_catalog: Option<super::protocols::gmx::Catalog>,
    checkpoint: Option<Checkpoint>,
    log_mode: LogMode,
    pub receipts: Option<ReceiptInventory>,
    pub wallet_tokens: Vec<BTreeSet<String>>,
    pub wallet_inventory_available: Vec<bool>,
    pub tracked_contracts: BTreeSet<String>,
    pub curve_claims: Option<Vec<BTreeSet<String>>>,
    pub curve_candidates: Vec<BTreeSet<String>>,
    pub convex_candidates: Vec<BTreeSet<usize>>,
    pub convex_reward_candidates: Vec<BTreeSet<String>>,
    pub discovery_notices: Vec<String>,
    pub retry_wallet_discovery: bool,
    pub convex_pools: Vec<ConvexPool>,
    pub convex_positions: Option<Vec<BTreeSet<usize>>>,
    pub pendle_claims: Option<Vec<BTreeSet<String>>>,
    pub pendle_indexed_tokens: Vec<BTreeSet<String>>,
    pub uniswap_v4_ids: Option<Vec<BTreeSet<U256>>>,
}

impl SessionDiscovery {
    pub fn commit_at(&mut self, block: &Block) {
        self.checkpoint = Some(Checkpoint {
            number: block.number,
            hash: block.hash,
        });
    }
}

pub(crate) struct NftTransfer {
    pub contract: String,
    pub id: U256,
    pub from: Address,
    pub to: Address,
}

#[derive(Default)]
pub(crate) struct WalletActivity {
    pub contracts: BTreeSet<String>,
    pub transfers: BTreeSet<String>,
    pub nfts: Vec<NftTransfer>,
    pub convex_pids: BTreeSet<usize>,
}

impl Evm {
    pub(super) async fn refresh_wallet_activity(
        &self,
        discovery: &mut SessionDiscovery,
        block: &Block,
    ) -> Result<Vec<WalletActivity>> {
        let mut activity: Vec<_> = self
            .config
            .wallets
            .iter()
            .map(|_| WalletActivity::default())
            .collect();
        if !(self.config.protocols.curve
            || self.config.protocols.convex
            || self.config.protocols.pendle
            || self.config.protocols.uniswap_v4
            || self.config.protocols.aave
            || self.config.protocols.neverland
            || self.config.protocols.curvance
            || self.config.protocols.venus
            || self.config.protocols.pancakeswap_v3
            || self.config.protocols.spark
            || self.config.protocols.maple
            || self.config.protocols.fluid)
        {
            return Ok(activity);
        }
        let Some(previous) = discovery.checkpoint.clone() else {
            return Ok(activity);
        };
        let limit = match discovery.log_mode {
            LogMode::Ranges => MAX_CATCH_UP_BLOCKS,
            LogMode::SingleBlock => MAX_SINGLE_BLOCK_CATCH_UP,
        };
        let reset = block.number < previous.number
            || block.number.saturating_sub(previous.number) > limit
            || self.block(previous.number).await?.hash != previous.hash;
        if reset {
            let log_mode = discovery.log_mode;
            *discovery = SessionDiscovery {
                log_mode,
                ..Default::default()
            };
            return Ok(activity);
        }
        let transfer = format!("{:#x}", keccak256(TRANSFER));
        let owner_events: Vec<_> = OWNER_EVENTS
            .iter()
            .map(|s| format!("{:#x}", keccak256(s)))
            .collect();
        let watched = self.watched_activity_contracts(discovery);
        if watched.is_empty() {
            return Ok(activity);
        }
        let owner_signatures = if self.nft_only_reconciliation() {
            json!(transfer)
        } else {
            json!(owner_events)
        };
        for (index, wallet) in self.config.wallets.iter().enumerate() {
            let owner = Address::from_str(&wallet.address)?;
            let owner_topic = format!("{:#x}", owner.into_word());
            let mut nfts = BTreeMap::new();
            let mut from = previous.number + 1;
            while from <= block.number {
                let query_logs = self.query_logs_supported.load(Ordering::Relaxed);
                let to = if query_logs {
                    block.number
                } else {
                    match discovery.log_mode {
                        LogMode::Ranges => from
                            .saturating_add(self.network.wallet_log_range_size() - 1)
                            .min(block.number),
                        LogMode::SingleBlock => from,
                    }
                };
                let topics = [
                    json!([owner_signatures, owner_topic]),
                    json!([transfer, null, owner_topic]),
                ];
                // Some public gateways require an address filter for ranges,
                // but accept wallet-topic queries for individual blocks.
                let mut logs = Vec::new();
                let mut retry_range = false;
                for filter in &topics {
                    let result = if query_logs {
                        self.query_wallet_logs(from, block, filter, previous.hash)
                            .await
                    } else {
                        self.wallet_logs(from, to, filter).await
                    };
                    match result {
                        Ok(rows) => logs.extend(rows),
                        Err(error)
                            if query_logs
                                && error
                                    .downcast_ref::<super::rpc::RpcError>()
                                    .is_some_and(|error| matches!(error.code, -32601 | -32004)) =>
                        {
                            // Endpoint capability is session state, independent
                            // of whether this portfolio refresh later commits.
                            self.query_logs_supported.store(false, Ordering::Relaxed);
                            retry_range = true;
                            break;
                        }
                        Err(error)
                            if !query_logs
                                && to > from
                                && standard_logs::range_rejected(&error) =>
                        {
                            discovery.log_mode = LogMode::SingleBlock;
                            retry_range = true;
                            break;
                        }
                        Err(error) => return Err(error),
                    }
                }
                if retry_range {
                    if matches!(discovery.log_mode, LogMode::SingleBlock)
                        && block.number.saturating_sub(previous.number) > MAX_SINGLE_BLOCK_CATCH_UP
                    {
                        *discovery = SessionDiscovery {
                            log_mode: LogMode::SingleBlock,
                            ..Default::default()
                        };
                        return Ok(self
                            .config
                            .wallets
                            .iter()
                            .map(|_| WalletActivity::default())
                            .collect());
                    }
                    continue;
                }
                for log in logs {
                    let contract = Address::from_str(
                        log["address"]
                            .as_str()
                            .context("Missing activity contract")?,
                    )?;
                    let contract = format!("{contract:#x}");
                    // Unrelated and spam-token events cannot expand protocol
                    // discovery or fail it through a nonstandard token ABI.
                    if !watched.contains(&contract) {
                        continue;
                    }
                    ensure!(log["removed"] != true, "Removed wallet activity log");
                    let at = quantity(&log["blockNumber"])?;
                    ensure!(
                        (from..=to).contains(&at),
                        "Wallet activity log outside requested block range"
                    );
                    if at == block.number {
                        ensure!(
                            log["blockHash"].as_str().is_some_and(
                                |h| h.eq_ignore_ascii_case(&format!("{:#x}", block.hash))
                            ),
                            "Wallet activity log block hash mismatch"
                        );
                    }
                    let topics = log["topics"]
                        .as_array()
                        .context("Missing wallet activity topics")?;
                    ensure!(topics.len() >= 2, "Missing wallet activity owner");
                    let signature = topics[0]
                        .as_str()
                        .context("Invalid wallet activity signature")?;
                    if signature.eq_ignore_ascii_case(&transfer) {
                        ensure!(
                            topics.len() == 3 || topics.len() == 4,
                            "Invalid wallet transfer topics"
                        );
                        let sender = topic_address(&topics[1])?;
                        let receiver = topic_address(&topics[2])?;
                        ensure!(
                            sender == owner || receiver == owner,
                            "Wallet transfer belongs to another owner"
                        );
                        if topics.len() == 3 {
                            activity[index].transfers.insert(contract.clone());
                        } else {
                            let id = U256::from_str(topics[3].as_str().context("Missing NFT ID")?)?;
                            let position = quantity(&log["logIndex"])?;
                            nfts.insert(
                                (at, position, contract.clone()),
                                NftTransfer {
                                    contract: contract.clone(),
                                    id,
                                    from: sender,
                                    to: receiver,
                                },
                            );
                        }
                    } else {
                        ensure!(
                            owner_events
                                .iter()
                                .any(|s| s.eq_ignore_ascii_case(signature))
                                && topic_address(&topics[1])? == owner,
                            "Unrelated wallet staking event"
                        );
                    }
                    if contract == super::protocols::convex::BOOSTER
                        && signature.eq_ignore_ascii_case(&format!(
                            "{:#x}",
                            keccak256("Deposited(address,uint256,uint256)")
                        ))
                    {
                        ensure!(topics.len() == 3, "Missing Convex deposit pool ID");
                        let pid =
                            U256::from_str(topics[2].as_str().context("Invalid Convex pool ID")?)?;
                        ensure!(pid < U256::from(5000), "Convex pool ID exceeds limit");
                        activity[index].convex_pids.insert(pid.to::<usize>());
                    }
                    activity[index].contracts.insert(contract);
                }
                from = to + 1;
            }
            activity[index].nfts = nfts.into_values().collect();
        }
        Ok(activity)
    }

    fn watched_activity_contracts(&self, discovery: &SessionDiscovery) -> BTreeSet<String> {
        if self.nft_only_reconciliation() {
            return if self.config.protocols.uniswap_v4 {
                BTreeSet::from([self.network.v4_manager().into()])
            } else {
                BTreeSet::new()
            };
        }
        let mut watched = discovery.tracked_contracts.clone();
        if let Some(pools) = self.bootstrap_state.curve.get() {
            for pool in pools.iter() {
                watched.insert(pool.lp.clone());
                watched.extend(pool.gauge.iter().cloned());
            }
        }
        if let Some(markets) = self.bootstrap_state.pendle.get() {
            for market in markets.iter() {
                watched.extend([
                    market.market.clone(),
                    market.pt.clone(),
                    market.yt.clone(),
                    market.sy.clone(),
                ]);
            }
        }
        if self.config.protocols.convex {
            watched.insert(super::protocols::convex::BOOSTER.into());
        }
        for pool in &discovery.convex_pools {
            watched.extend([pool.deposit.clone(), pool.rewards.clone()]);
            watched.extend(pool.extras.iter().map(|(contract, _)| contract.clone()));
        }
        if self.config.protocols.uniswap_v4 {
            watched.insert(self.network.v4_manager().into());
        }
        watched
    }
}

fn topic_address(value: &Value) -> Result<Address> {
    let word = B256::from_str(value.as_str().context("Missing address topic")?)?;
    ensure!(
        word.as_slice()[..12].iter().all(|b| *b == 0),
        "Invalid address topic padding"
    );
    Ok(Address::from_slice(&word.as_slice()[12..]))
}
