//! Shared ERC-4626 quantities. Receipt identity comes from protocol discovery;
//! amounts, impairment-aware conversions, and withdrawal claims come from B.
use super::{ProtocolPosition, ProtocolRead, address, call, decode, math::mul_div};
use crate::chains::evm::{
    Evm,
    abi::{Call3, ERC20, NATIVE_CURRENCY},
    bootstrap::Registry,
    reconciliation::SessionDiscovery,
    rpc::Block,
};
use alloy_primitives::{Address, U256};
use alloy_sol_types::sol;
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

sol! {
    interface Vault {
        function asset() external view returns (address);
        function convertToAssets(uint256 shares) external view returns (uint256);
        function convertToExitAssets(uint256 shares) external view returns (uint256);
        function maxWithdraw(address owner) external view returns (uint256);
        function manager() external view returns (address);
        function totalAssets() external view returns(uint256);
        function totalSupply() external view returns(uint256);
        function unrealizedLosses() external view returns(uint256);
    }
    interface MapleManager { function withdrawalManager() external view returns (address); }
    interface MapleQueue {
        function pool() external view returns (address);
        function userEscrowedShares(address owner) external view returns (uint256);
        function manualSharesAvailable(address owner) external view returns (uint256);
    }
    interface SparkIntents {
        function withdrawRequests(address account,address vault) external view returns(uint256 requestId,uint256 shares,address recipient,uint256 deadline);
    }
}

pub const SPARK_INTENTS: &str = "0x592b7db9906e6f8924c4d74c2a0ab86ce44fdddf";
fn supports_intents(spec: &VaultSpec) -> bool {
    [
        "0x28b3a8fb53b741a8fd78c0fb9a6b2393d896a43d",
        "0xe2e7a17dff93280dec073c995595155283e3c372",
    ]
    .contains(&spec.contract.as_str())
}

#[derive(Clone)]
pub(super) struct VaultSpec {
    pub contract: String,
    pub protocol: &'static str,
    pub name: String,
    pub maple_exit: bool,
    pub trusted_underlying: bool,
    pub owners: Option<std::collections::BTreeSet<usize>>,
}

impl VaultSpec {
    pub fn new(
        contract: impl Into<String>,
        protocol: &'static str,
        name: impl Into<String>,
    ) -> Self {
        Self {
            contract: contract.into().to_ascii_lowercase(),
            protocol,
            name: name.into(),
            maple_exit: protocol == "Maple",
            trusted_underlying: protocol != "Morpho Vaults",
            owners: None,
        }
    }
}

/// Deployment identity directory, never quantities. Addresses are from the
/// Spark registry, Sky Chainlog, and Maple's mainnet asset integration guide.
pub(super) fn static_vaults(spark: bool, maple: bool) -> Vec<VaultSpec> {
    let mut result = Vec::new();
    if spark {
        for (contract, name) in [
            ("0x28b3a8fb53b741a8fd78c0fb9a6b2393d896a43d", "spUSDC"),
            ("0xe2e7a17dff93280dec073c995595155283e3c372", "spUSDT"),
            ("0xfe6eb3b609a7c8352a241f7f3a21cea4e9209b8f", "spETH"),
            ("0x80128dbb9f07b93dde62a6daeadb69ed14a7d354", "spPYUSD"),
            (
                "0xbc65ad17c5c0a2a4d159fa5a503f4992c7b545fe",
                "sUSDC (legacy)",
            ),
            ("0xa3931d71877c0e7a3148cb7eb4463524fec27fbd", "sUSDS"),
            ("0x99cd4ec3f88a45940936f469e4bb72a2a701eeb9", "stUSDS"),
            (
                "0x83f20f44975d03b1b09e64809b757c47f942beea",
                "sDAI (legacy)",
            ),
        ] {
            result.push(VaultSpec::new(contract, "Spark / Sky Savings", name));
        }
    }
    if maple {
        for (contract, name) in [
            ("0x80ac24aa929eaf5013f6436cda2a7ba190f5cc0b", "syrupUSDC"),
            ("0x356b8d89c1e1239cbbb9de4815c39a1474d5ba7d", "syrupUSDT"),
            ("0x87b65c4aaffa76881f9e96f3e7ed945ddfc3cd7a", "syrupUSDG"),
        ] {
            result.push(VaultSpec::new(contract, "Maple", name));
        }
    }
    result
}

pub(super) fn conversion(spec: &VaultSpec, shares: U256) -> Result<Call3> {
    if spec.maple_exit {
        let mut request = call(&spec.contract, Vault::convertToExitAssetsCall { shares })?;
        request.allowFailure = true;
        Ok(request)
    } else {
        call(&spec.contract, Vault::convertToAssetsCall { shares })
    }
}

impl Evm {
    pub(super) async fn read_vaults(
        &self,
        specs: &[VaultSpec],
        block: &Block,
        discovery: &SessionDiscovery,
    ) -> Result<ProtocolRead> {
        let held_candidates: Vec<Vec<bool>> = specs
            .iter()
            .map(|spec| {
                (0..self.config.wallets.len())
                    .map(|wallet| {
                        spec.owners
                            .as_ref()
                            .is_some_and(|owners| owners.contains(&wallet))
                            || self.receipt_is_candidate(discovery, wallet, &spec.contract)
                    })
                    .collect()
            })
            .collect();
        let mut calls = Vec::new();
        for (index, spec) in specs.iter().enumerate() {
            for (wallet_index, wallet) in self.config.wallets.iter().enumerate() {
                if held_candidates[index][wallet_index] {
                    calls.push(call(
                        &spec.contract,
                        ERC20::balanceOfCall {
                            wallet: Address::from_str(&wallet.address)?,
                        },
                    )?);
                }
                if supports_intents(spec) {
                    calls.push(call(
                        SPARK_INTENTS,
                        SparkIntents::withdrawRequestsCall {
                            account: Address::from_str(&wallet.address)?,
                            vault: Address::from_str(&spec.contract)?,
                        },
                    )?);
                }
            }
            if spec.maple_exit {
                calls.push(call(&spec.contract, Vault::managerCall {})?);
            }
        }
        let mut balances = self.multicall(&calls, block).await?.into_iter();
        let mut held = BTreeMap::new();
        let mut intents = BTreeMap::new();
        let mut maple = Vec::new();
        calls.clear();
        for (index, spec) in specs.iter().enumerate() {
            for (wallet, _) in self.config.wallets.iter().enumerate() {
                held.insert(
                    (index, wallet),
                    if held_candidates[index][wallet] {
                        decode::<ERC20::balanceOfCall>(
                            &balances.next().context("Missing vault shares")?,
                        )?
                    } else {
                        U256::ZERO
                    },
                );
                if supports_intents(spec) {
                    intents.insert(
                        (index, wallet),
                        decode::<SparkIntents::withdrawRequestsCall>(
                            &balances.next().context("Missing Spark withdrawal intent")?,
                        )?,
                    );
                }
            }
            if spec.maple_exit {
                let manager = decode::<Vault::managerCall>(
                    &balances.next().context("Missing Maple manager")?,
                )?;
                ensure!(manager != Address::ZERO, "Maple vault has no manager");
                calls.push(call(
                    &address(manager),
                    MapleManager::withdrawalManagerCall {},
                )?);
                maple.push(index);
            }
        }
        let managers = self.multicall(&calls, block).await?;
        let mut queues = Vec::new();
        calls.clear();
        for (index, result) in maple.into_iter().zip(managers) {
            let queue = decode::<MapleManager::withdrawalManagerCall>(&result)?;
            ensure!(
                queue != Address::ZERO,
                "Maple vault has no withdrawal manager"
            );
            let queue = address(queue);
            calls.push(call(&queue, MapleQueue::poolCall {})?);
            for wallet in &self.config.wallets {
                let owner = Address::from_str(&wallet.address)?;
                calls.push(call(&queue, MapleQueue::userEscrowedSharesCall { owner })?);
                calls.push(call(
                    &queue,
                    MapleQueue::manualSharesAvailableCall { owner },
                )?);
            }
            queues.push((index, queue));
        }
        let mut queue_states = self.multicall(&calls, block).await?.into_iter();
        let mut queued = BTreeMap::new();
        for (index, queue) in queues {
            ensure!(
                address(decode::<MapleQueue::poolCall>(
                    &queue_states
                        .next()
                        .context("Missing Maple queue identity")?
                )?) == specs[index].contract,
                "Maple queue belongs to another pool"
            );
            for (wallet, _) in self.config.wallets.iter().enumerate() {
                let pending = decode::<MapleQueue::userEscrowedSharesCall>(
                    &queue_states
                        .next()
                        .context("Missing Maple pending shares")?,
                )?;
                let available = decode::<MapleQueue::manualSharesAvailableCall>(
                    &queue_states
                        .next()
                        .context("Missing Maple available shares")?,
                )?;
                queued.insert((index, wallet), (pending, available, queue.clone()));
            }
        }
        let mut output = ProtocolRead::default();
        for (index, spec) in specs.iter().enumerate() {
            output.receipts.insert(spec.contract.clone());
            for (wallet, _) in self.config.wallets.iter().enumerate() {
                let shares = held[&(index, wallet)];
                let mut position =
                    ProtocolPosition::new(wallet, spec.protocol, &spec.contract, &spec.name);
                position.add(&spec.contract, shares, "deposit");
                position.details = format!(
                    "ERC-4626 vault {} · wallet raw shares {shares}. Converted to underlying assets at the snapshot block; this is position value, not a guarantee of immediate withdrawal liquidity.",
                    spec.contract
                );
                position.accounts.push(spec.contract.clone());
                if let Some(intent) = intents
                    .get(&(index, wallet))
                    .filter(|intent| intent.requestId != U256::ZERO)
                {
                    position.accounts.push(SPARK_INTENTS.into());
                    position.details.push_str(&format!("\nSpark withdrawal intent {} · raw shares {} · recipient {} · deadline {} · expired {}. Intent shares remain in the owner's wallet and are already counted; this request is not an additional asset.",intent.requestId,intent.shares,intent.recipient,intent.deadline,intent.deadline<U256::from(block.timestamp)));
                }
                if let Some((pending, available, queue)) = queued.get(&(index, wallet)) {
                    position.add(&spec.contract, *pending, "withdrawal pending");
                    position.add(&spec.contract, *available, "withdrawal available");
                    position.accounts.push(queue.clone());
                    position.details.push_str(&format!("\nMaple queue {queue} · pending raw shares {pending} · manual-redemption raw shares {available}. Escrowed claims are counted once, separately from wallet shares. Exit conversion includes unrealized impairments."));
                }
                if !position.legs.is_empty() {
                    position.ignored = self.filter.ignore.contains(&spec.contract);
                    output.positions.push(position);
                }
            }
        }
        let mut calls = Vec::new();
        for position in &output.positions {
            let mut request = call(
                &position.id,
                Vault::maxWithdrawCall {
                    owner: Address::from_str(&self.config.wallets[position.wallet].address)?,
                },
            )?;
            request.allowFailure = true;
            calls.push(request);
            let mut symbol = call(&position.id, ERC20::symbolCall {})?;
            symbol.allowFailure = true;
            calls.push(symbol);
        }
        let metadata = self.multicall(&calls, block).await?;
        for (position, values) in output.positions.iter_mut().zip(metadata.chunks_exact(2)) {
            let result = &values[0];
            if result.success {
                let amount = decode::<Vault::maxWithdrawCall>(result)?;
                position.details.push_str(&format!("\nVault maxWithdraw(account): {amount} raw underlying units at this block; separate withdrawal escrow claims are reported above."));
            } else {
                position.details.push_str("\nVault maxWithdraw is unavailable; position value remains based on share conversion.");
            }
            if values[1].success
                && let Ok(symbol) = decode::<ERC20::symbolCall>(&values[1])
            {
                let symbol: String = symbol
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(80)
                    .collect();
                if !symbol.is_empty() {
                    position.name = symbol;
                }
            }
        }
        Ok(output)
    }

    /// Also unwrap recognized shares pledged as collateral or inside other
    /// protocol positions. Liability kinds survive every conversion layer.
    pub(super) async fn expand_vault_legs(
        &self,
        read: &mut ProtocolRead,
        specs: &[VaultSpec],
        registry: &mut Registry,
        block: &Block,
    ) -> Result<()> {
        let specs: BTreeMap<_, _> = specs
            .iter()
            .map(|spec| (spec.contract.clone(), spec))
            .collect();
        let mut assets = BTreeMap::new();
        let mut cache = BTreeMap::new();
        for depth in 0..8 {
            let requested: BTreeSet<_> = read
                .positions
                .iter()
                .flat_map(|position| &position.legs)
                .filter(|leg| specs.contains_key(&leg.mint))
                .map(|leg| (leg.mint.clone(), leg.amount))
                .collect();
            if requested.is_empty() {
                return Ok(());
            }
            let missing: Vec<_> = requested
                .iter()
                .map(|(mint, _)| mint)
                .filter(|mint| !assets.contains_key(*mint))
                .cloned()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let calls = missing
                .iter()
                .map(|mint| call(mint, Vault::assetCall {}))
                .collect::<Result<Vec<_>>>()?;
            for (mint, result) in missing
                .into_iter()
                .zip(self.multicall(&calls, block).await?)
            {
                let asset = decode::<Vault::assetCall>(&result)?;
                let asset = if asset == Address::ZERO {
                    NATIVE_CURRENCY.into()
                } else {
                    address(asset)
                };
                ensure!(asset != mint, "Vault conversion cycle");
                if asset != NATIVE_CURRENCY {
                    registry.recognize(&asset, "Vault underlying", specs[&mint].trusted_underlying);
                }
                assets.insert(mint, asset);
            }
            let missing: Vec<_> = requested
                .into_iter()
                .filter(|key| !cache.contains_key(key))
                .collect();
            let calls = missing
                .iter()
                .map(|(mint, amount)| conversion(specs[mint], *amount))
                .collect::<Result<Vec<_>>>()?;
            let mut fallback = BTreeSet::new();
            for (key, result) in missing
                .into_iter()
                .zip(self.multicall(&calls, block).await?)
            {
                // Both conversion signatures return a single uint256.
                if result.success {
                    cache.insert(key, decode::<Vault::convertToAssetsCall>(&result)?);
                } else {
                    ensure!(specs[&key.0].maple_exit, "Vault conversion failed");
                    fallback.insert(key);
                }
            }
            // Older Maple deployments expose the same impairment accounting
            // through totals rather than a dedicated convertToExitAssets view.
            let contracts: BTreeSet<_> = fallback.iter().map(|(mint, _)| mint.clone()).collect();
            let mut calls = Vec::new();
            for mint in &contracts {
                calls.push(call(mint, Vault::totalAssetsCall {})?);
                calls.push(call(mint, Vault::unrealizedLossesCall {})?);
                calls.push(call(mint, Vault::totalSupplyCall {})?);
            }
            let results = self.multicall(&calls, block).await?;
            let mut nav = BTreeMap::new();
            for (mint, values) in contracts.into_iter().zip(results.chunks_exact(3)) {
                let gross = decode::<Vault::totalAssetsCall>(&values[0])?;
                let losses = decode::<Vault::unrealizedLossesCall>(&values[1])?;
                let supply = decode::<Vault::totalSupplyCall>(&values[2])?;
                nav.insert(
                    mint,
                    (
                        gross
                            .checked_sub(losses)
                            .context("Maple impairments exceed total assets")?,
                        supply,
                    ),
                );
            }
            for (mint, shares) in fallback {
                let (assets, supply) = nav[&mint];
                cache.insert((mint, shares), mul_div(shares, assets, supply, false)?);
            }
            for position in &mut read.positions {
                for leg in &mut position.legs {
                    if let Some(asset) = assets.get(&leg.mint) {
                        let original = leg.mint.clone();
                        let shares = leg.amount;
                        leg.amount = cache[&(original.clone(), shares)];
                        leg.mint = asset.clone();
                        position.accounts.push(original.clone());
                        position.details.push_str(&format!("\nVault layer {}: {shares} raw shares of {original} → {} raw units of {asset} ({})", depth+1, leg.amount, leg.kind));
                    }
                }
                position.legs.retain(|leg| leg.amount != U256::ZERO);
            }
        }
        ensure!(
            !read
                .positions
                .iter()
                .flat_map(|position| &position.legs)
                .any(|leg| specs.contains_key(&leg.mint)),
            "Vault nesting exceeds eight layers"
        );
        Ok(())
    }
}
