//! V4 token IDs are indexer hints. NFT count, ownership, pool keys, liquidity,
//! fee growth, and prices are checked using the shared EVM snapshot path.
use super::{Leg, ProtocolPosition, ProtocolRead, address, call, decode, math};
use crate::chains::evm::{
    Evm,
    abi::NATIVE_CURRENCY,
    bootstrap::Registry,
    reconciliation::{SessionDiscovery, WalletActivity},
    rpc::Block,
};
use alloy_primitives::{Address, B256, U256, aliases::I24, keccak256};
use alloy_sol_types::{SolValue, sol};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

mod configured;
mod inventory;

// https://developers.uniswap.org/docs/protocols/v4/deployments
pub const POSITION_MANAGER: &str = "0xbd216513d74c8cf14cf4747e6aaa6420ff64ee9e";
pub const POOL_MANAGER: &str = "0x000000000004444c5dc75cb358380d2e3de08a90";
pub const STATE_VIEW: &str = "0x7ffe42c4a5deea5b0fec41c94c136cf115597227";

sol! {
    struct PoolKey {
        address currency0;
        address currency1;
        uint24 fee;
        int24 tickSpacing;
        address hooks;
    }
    interface PositionManagerV4 {
        function poolManager() external view returns (address);
        function balanceOf(address wallet) external view returns (uint256);
        function ownerOf(uint256 tokenId) external view returns (address);
        function getPoolAndPositionInfo(uint256 tokenId) external view returns (PoolKey poolKey, uint256 info);
    }
    interface StateView {
        function poolManager() external view returns (address);
        function getSlot0(bytes32 poolId) external view returns (
            uint160 sqrtPriceX96, int24 tick, uint24 protocolFee, uint24 lpFee
        );
        function getFeeGrowthInside(bytes32 poolId, int24 tickLower, int24 tickUpper) external view returns (
            uint256 feeGrowthInside0X128, uint256 feeGrowthInside1X128
        );
        function getPositionInfo(bytes32 poolId, bytes32 positionId) external view returns (
            uint128 liquidity, uint256 feeGrowthInside0LastX128, uint256 feeGrowthInside1LastX128
        );
    }
}

struct OwnedPosition {
    wallet: usize,
    id: U256,
    key: PoolKey,
    pool_id: B256,
    lower: i32,
    upper: i32,
}

fn signed_tick(info: U256, offset: usize) -> i32 {
    let bits = ((info >> offset) & U256::from(0xff_ffff)).to::<u32>();
    ((bits << 8) as i32) >> 8
}

fn currency_mint(currency: Address) -> String {
    if currency == Address::ZERO {
        NATIVE_CURRENCY.into()
    } else {
        address(currency)
    }
}

/// Core uses the position manager as owner and the NFT ID as the bytes32 salt.
fn position_key(manager: &str, id: U256, lower: i32, upper: i32) -> Result<B256> {
    let mut bytes = Vec::with_capacity(58);
    bytes.extend_from_slice(Address::from_str(manager)?.as_slice());
    bytes.extend_from_slice(&I24::try_from(lower)?.to_be_bytes::<3>());
    bytes.extend_from_slice(&I24::try_from(upper)?.to_be_bytes::<3>());
    bytes.extend_from_slice(&id.to_be_bytes::<32>());
    Ok(keccak256(bytes))
}

/// One-refresh identity plan. The root checks are read at B, then only HTTP
/// discovery runs in parallel with the other protocols' sequential RPC reads.
pub(super) struct V4Inventory {
    ids: Vec<BTreeSet<U256>>,
    rediscover: Vec<(usize, usize)>,
    unavailable: Vec<(usize, usize)>,
}

impl Evm {
    pub(super) async fn prepare_v4_inventory(
        &self,
        block: &Block,
        discovery: &SessionDiscovery,
        activity: &[WalletActivity],
    ) -> Result<V4Inventory> {
        let manager = self.network.v4_manager();
        let pool_manager = self.network.v4_pool_manager();
        let state_view = self.network.v4_state_view();
        let mut calls = vec![
            call(manager, PositionManagerV4::poolManagerCall {})?,
            call(state_view, StateView::poolManagerCall {})?,
        ];
        for wallet in &self.config.wallets {
            calls.push(call(
                manager,
                PositionManagerV4::balanceOfCall {
                    wallet: Address::from_str(&wallet.address)?,
                },
            )?);
        }
        let roots = self.multicall(&calls, block).await?;
        ensure!(
            address(decode::<PositionManagerV4::poolManagerCall>(&roots[0])?) == pool_manager
                && address(decode::<StateView::poolManagerCall>(&roots[1])?) == pool_manager,
            "Uniswap v4 pool manager mismatch"
        );
        let mut ids = discovery
            .uniswap_v4_ids
            .clone()
            .unwrap_or_else(|| vec![BTreeSet::new(); self.config.wallets.len()]);
        let mut counts = Vec::new();
        for (wallet, result) in roots.iter().skip(2).enumerate() {
            let count = decode::<PositionManagerV4::balanceOfCall>(result)?;
            ensure!(
                count <= U256::from(self.config.protocols.max_positions_per_wallet),
                "Uniswap v4 NFT count exceeds max_positions_per_wallet"
            );
            counts.push(count.to::<usize>());
            let owner = Address::from_str(&self.config.wallets[wallet].address)?;
            for transfer in activity[wallet]
                .nfts
                .iter()
                .filter(|t| t.contract == manager)
            {
                if transfer.to == owner {
                    ids[wallet].insert(transfer.id);
                } else if transfer.from == owner {
                    ids[wallet].remove(&transfer.id);
                }
            }
            if count == U256::ZERO {
                ids[wallet].clear();
            }
        }
        self.seed_v4_hints(&mut ids, &counts, discovery.uniswap_v4_ids.is_none(), block)
            .await?;
        let rediscover = counts
            .into_iter()
            .enumerate()
            .filter(|(wallet, count)| ids[*wallet].len() != *count)
            .collect();
        Ok(V4Inventory {
            ids,
            rediscover,
            unavailable: Vec::new(),
        })
    }

    pub(super) async fn discover_v4_inventory(
        &self,
        mut inventory: V4Inventory,
    ) -> Result<V4Inventory> {
        for (wallet, count) in &inventory.rediscover {
            match self
                .discover_v4_ids(&self.config.wallets[*wallet].address, *count)
                .await
            {
                Ok(ids) => inventory.ids[*wallet] = ids.into_iter().collect(),
                Err(_) if self.network != crate::chains::evm::network::Network::Ethereum => {
                    // A usable inventory service may be absent or unavailable.
                    // Preserve the same-block NFT custody count as an unknown
                    // claim instead of inventing zero liquidity or mixing old IDs.
                    inventory.ids[*wallet].clear();
                    inventory.unavailable.push((*wallet, *count));
                }
                Err(error) => return Err(error),
            }
        }
        Ok(inventory)
    }

    pub(super) async fn read_uniswap_v4(
        &self,
        block: &Block,
        registry: &mut Registry,
        discovery: &mut SessionDiscovery,
        prepared: V4Inventory,
    ) -> Result<ProtocolRead> {
        let manager = self.network.v4_manager();
        let pool_manager = self.network.v4_pool_manager();
        let state_view = self.network.v4_state_view();
        let mut calls = Vec::new();
        let mut inventory = Vec::new();
        let mut seen = BTreeSet::new();
        for (wallet, ids) in prepared.ids.iter().enumerate() {
            for id in ids.iter().copied() {
                ensure!(seen.insert(id), "Duplicate Uniswap v4 NFT across wallets");
                calls.push(call(
                    manager,
                    PositionManagerV4::ownerOfCall { tokenId: id },
                )?);
                calls.push(call(
                    manager,
                    PositionManagerV4::getPoolAndPositionInfoCall { tokenId: id },
                )?);
                inventory.push((wallet, id));
            }
        }
        discovery.uniswap_v4_ids = if prepared.unavailable.is_empty() {
            Some(prepared.ids)
        } else {
            None
        };
        let states = self.multicall(&calls, block).await?;
        let mut owned = Vec::new();
        let mut pool_ids = BTreeSet::new();
        let mut ranges = BTreeSet::new();
        for ((wallet, id), values) in inventory.into_iter().zip(states.chunks_exact(2)) {
            ensure!(
                address(decode::<PositionManagerV4::ownerOfCall>(&values[0])?)
                    == self.config.wallets[wallet].address,
                "Uniswap v4 NFT ownership mismatch; discovery may lag the snapshot block"
            );
            let position = decode::<PositionManagerV4::getPoolAndPositionInfoCall>(&values[1])?;
            let key = position.poolKey;
            let pool_id = keccak256(key.abi_encode());
            let lower = signed_tick(position.info, 8);
            let upper = signed_tick(position.info, 32);
            let spacing = key.tickSpacing.as_i32();
            ensure!(
                key.currency0 < key.currency1 && (1..=32767).contains(&spacing),
                "Invalid Uniswap v4 pool key"
            );
            ensure!(
                (-887272..=887272).contains(&lower)
                    && (-887272..=887272).contains(&upper)
                    && lower < upper
                    && lower % spacing == 0
                    && upper % spacing == 0,
                "Invalid Uniswap v4 tick range"
            );
            ensure!(
                pool_id.as_slice()[..25] == position.info.to_be_bytes::<32>()[..25],
                "Uniswap v4 pool ID mismatch"
            );
            pool_ids.insert(pool_id);
            ranges.insert((pool_id, lower, upper));
            owned.push(OwnedPosition {
                wallet,
                id,
                key,
                pool_id,
                lower,
                upper,
            });
        }
        // Shared pools and ranges are read once, even across multiple wallets.
        calls.clear();
        for pool_id in &pool_ids {
            calls.push(call(
                state_view,
                StateView::getSlot0Call { poolId: *pool_id },
            )?);
        }
        for (pool_id, lower, upper) in &ranges {
            calls.push(call(
                state_view,
                StateView::getFeeGrowthInsideCall {
                    poolId: *pool_id,
                    tickLower: I24::try_from(*lower)?,
                    tickUpper: I24::try_from(*upper)?,
                },
            )?);
        }
        for position in &owned {
            calls.push(call(
                state_view,
                StateView::getPositionInfoCall {
                    poolId: position.pool_id,
                    positionId: position_key(manager, position.id, position.lower, position.upper)?,
                },
            )?);
        }
        let mut results = self.multicall(&calls, block).await?.into_iter();
        let mut pools = BTreeMap::new();
        for pool_id in pool_ids {
            let state = decode::<StateView::getSlot0Call>(
                &results.next().context("Missing v4 pool state")?,
            )?;
            ensure!(
                state.sqrtPriceX96 != 0 && (-887272..=887272).contains(&state.tick.as_i32()),
                "Invalid Uniswap v4 pool price/tick"
            );
            pools.insert(pool_id, state);
        }
        let mut growth = BTreeMap::new();
        for range in ranges {
            growth.insert(
                range,
                decode::<StateView::getFeeGrowthInsideCall>(
                    &results.next().context("Missing v4 fee growth")?,
                )?,
            );
        }
        let mut output = ProtocolRead::default();
        output.receipts.insert(manager.into());
        for (wallet, count) in prepared.unavailable {
            let mut position = ProtocolPosition::new(
                wallet,
                "Uniswap v4",
                format!("{manager}/unresolved"),
                format!("{count} held NFTs · discovery unavailable"),
            );
            position.accounts = vec![manager.into()];
            position.valuation_error =
                Some("NFT IDs unavailable from indexer; liquidity and fees are unknown".into());
            position.details = format!(
                "The canonical {} position manager reports {count} NFTs owned by this wallet at block {}. The indexer could not supply a complete validated ID set. These claims remain unpriced; no API balances, stale IDs or catalog-wide scan are used. Discovery retries next refresh.",
                self.network.name(),
                block.number
            );
            output.positions.push(position);
            output.notices.push(format!(
                "{} Uniswap v4 discovery incomplete: {count} held NFTs remain unpriced; configure a working uniswap_v4_indexer_url", self.network.name()
            ));
        }
        for position in owned {
            let state = decode::<StateView::getPositionInfoCall>(
                &results.next().context("Missing v4 position state")?,
            )?;
            if state.liquidity == 0 {
                continue;
            }
            let pool = &pools[&position.pool_id];
            let inside = &growth[&(position.pool_id, position.lower, position.upper)];
            let principal = math::principal(
                state.liquidity,
                pool.sqrtPriceX96.to::<U256>(),
                position.lower,
                position.upper,
            )?;
            let fees = [
                math::v4_fees(
                    state.liquidity,
                    inside.feeGrowthInside0X128,
                    state.feeGrowthInside0LastX128,
                )?,
                math::v4_fees(
                    state.liquidity,
                    inside.feeGrowthInside1X128,
                    state.feeGrowthInside1LastX128,
                )?,
            ];
            let tokens = [
                currency_mint(position.key.currency0),
                currency_mint(position.key.currency1),
            ];
            let mut labels = Vec::new();
            let mut legs = Vec::new();
            for (index, mint) in tokens.iter().enumerate() {
                if mint == NATIVE_CURRENCY {
                    labels.push(self.network.native_symbol().to_owned());
                } else {
                    registry.recognize(
                        mint,
                        &format!("{}…{}", &mint[..8], &mint[mint.len() - 4..]),
                        false,
                    );
                    labels.push(registry.tokens[mint].symbol.clone());
                }
                for (amount, kind) in [(principal[index], "principal"), (fees[index], "fees")] {
                    if amount != U256::ZERO {
                        legs.push(Leg {
                            mint: mint.clone(),
                            amount,
                            kind,
                        });
                    }
                }
            }
            let hooks = address(position.key.hooks);
            let valuation_error = (position.key.hooks != Address::ZERO).then(|| format!(
                "Custom hook {hooks}: core principal/fees are shown, but hook-specific withdrawal accounting is not supported"
            ));
            output.positions.push(ProtocolPosition {
                wallet: position.wallet,
                protocol: "Uniswap v4",
                id: format!("{manager}/{}", position.id),
                name: format!("{}/{} #{}", labels[0], labels[1], position.id),
                legs,
                accounts: vec![manager.into(), pool_manager.into(), state_view.into(), tokens[0].clone(), tokens[1].clone()],
                details: format!(
                    "Uniswap v4 NFT {} · pool {:#x} · ticks {}…{} · liquidity {}\n\
                    Hooks {hooks} · native ETH is distinct from WETH. Core principal and accrued fees \
                    use the position manager as owner and NFT ID as salt. Removed liquidity and fees \
                    settled by earlier actions are excluded. External hook/subscriber rewards and \
                    third-party vault custody are excluded.",
                    position.id, position.pool_id, position.lower, position.upper, state.liquidity
                ),
                liquidation_ltv: None,
                ignored: false,
                valuation_error,
            });
        }
        Ok(output)
    }

    /// The indexer supplies IDs only. Unique IDs + matching on-chain count +
    /// same-block ownerOf checks prove completeness without trusting its balances.
    async fn discover_v4_ids(&self, wallet: &str, expected: usize) -> Result<Vec<U256>> {
        let base = self
            .config
            .protocols
            .uniswap_v4_indexer_url
            .as_deref()
            .context("No Uniswap v4 NFT indexer configured for this network")?;
        if inventory::is_routescan(base, self.network.chain_id()) {
            return self.discover_routescan_v4_ids(base, wallet, expected).await;
        }
        use crate::config::evm::{ETHEREUM_LEGACY_V4_INDEXER_URL, ETHEREUM_V4_INDEXER_URL};
        use std::sync::atomic::Ordering::Relaxed;

        let legacy = self.network == crate::chains::evm::network::Network::Ethereum
            && base.trim_end_matches('/') == ETHEREUM_LEGACY_V4_INDEXER_URL;
        let denied = &self.bootstrap_state.legacy_v4_indexer_denied;
        if !legacy || !denied.load(Relaxed) {
            match self
                .discover_blockscout_v4_ids(base, wallet, expected)
                .await
            {
                Err(error) if legacy && indexer_access_denied(&error) => {
                    denied.store(true, Relaxed)
                }
                result => return result,
            }
        }
        self.discover_routescan_v4_ids(ETHEREUM_V4_INDEXER_URL, wallet, expected)
            .await
            .context("Ethereum v4 discovery via Routescan after Blockscout denied access")
    }

    async fn discover_blockscout_v4_ids(
        &self,
        base: &str,
        wallet: &str,
        expected: usize,
    ) -> Result<Vec<U256>> {
        let manager = self.network.v4_manager();
        let endpoint = format!("{}/tokens/{manager}/instances", base.trim_end_matches('/'));
        let mut ids = BTreeSet::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors = BTreeSet::new();
        for _ in 0..100 {
            let mut request = self
                .http
                .client
                .get(&endpoint)
                .query(&[("holder_address_hash", wallet)]);
            if let Some(cursor) = &cursor {
                request = request.query(&[("unique_token", cursor)]);
            }
            let page = self
                .http
                .json(request)
                .await
                .context("Uniswap v4 NFT discovery")?;
            let items = page["items"]
                .as_array()
                .context("Invalid v4 NFT discovery response")?;
            ensure!(
                items.len() <= self.config.protocols.max_positions_per_wallet,
                "Oversized v4 NFT discovery page"
            );
            for item in items {
                let id = U256::from_str(item["id"].as_str().context("Invalid v4 NFT ID")?)?;
                ensure!(
                    id != U256::ZERO && ids.insert(id),
                    "Invalid/duplicate v4 NFT discovery ID"
                );
                ensure!(
                    ids.len() <= expected,
                    "Uniswap v4 discovery count exceeds on-chain NFT count"
                );
            }
            let next = &page["next_page_params"];
            if next.is_null() {
                ensure!(
                    ids.len() == expected,
                    "Uniswap v4 discovery found {} of {expected} on-chain NFTs; retaining the previous snapshot",
                    ids.len()
                );
                return Ok(ids.into_iter().collect());
            }
            ensure!(
                !items.is_empty(),
                "Empty v4 NFT discovery page has a continuation"
            );
            let value = &next["unique_token"];
            let value = match value {
                Value::String(value) => U256::from_str(value)?,
                Value::Number(value) => {
                    U256::from(value.as_u64().context("Invalid v4 discovery cursor")?)
                }
                _ => anyhow::bail!("Missing v4 discovery pagination cursor"),
            };
            ensure!(
                seen_cursors.insert(value),
                "Repeated v4 discovery pagination cursor"
            );
            cursor = Some(value.to_string());
        }
        anyhow::bail!("Uniswap v4 NFT discovery exceeded 100 pages")
    }
}

fn indexer_access_denied(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<crate::http::HttpStatusError>()
        .is_some_and(|status| {
            matches!(
                status.0,
                reqwest::StatusCode::UNAUTHORIZED
                    | reqwest::StatusCode::FORBIDDEN
                    | reqwest::StatusCode::PAYMENT_REQUIRED
            )
        })
}

#[cfg(test)]
mod tests {
    use super::indexer_access_denied;
    use crate::http::HttpStatusError;
    use reqwest::StatusCode;

    #[test]
    fn legacy_indexer_switches_only_on_an_explicit_access_denial() {
        for (status, should_switch) in [
            (StatusCode::FORBIDDEN, true),
            (StatusCode::PAYMENT_REQUIRED, true),
            (StatusCode::UNAUTHORIZED, true),
            (StatusCode::TOO_MANY_REQUESTS, false),
            (StatusCode::BAD_GATEWAY, false),
        ] {
            let error = anyhow::Error::new(HttpStatusError(status)).context("NFT discovery");
            assert_eq!(indexer_access_denied(&error), should_switch);
        }
        assert!(!indexer_access_denied(&anyhow::anyhow!("invalid page")));
    }
}
