//! Indexed IDs are discovery hints. Canonical Blue and vault factories verify
//! identities; interest, shares, collateral and liabilities are read at B.
use super::{
    ProtocolPosition, ProtocolRead, address, call, decode, math::mul_div, vaults::VaultSpec,
};
use crate::chains::evm::{Evm, bootstrap::Registry, rpc::Block};
use alloy_primitives::{Address, B256, U256, keccak256};
use alloy_sol_types::{SolValue, sol};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

pub const CORE: &str = "0xbbbbbbbbbb9cc5e90e3b3af64bdaf62c37eeffcb";
pub const VAULT_V1_FACTORY: &str = "0x1897a8997241c1cd4bd0698647e4eb7213535c24";
pub const VAULT_V1_LEGACY_FACTORY: &str = "0xa9c3d3a366466fa809d1ae982fb2c46e5fc41101";
pub const VAULT_V2_FACTORY: &str = "0xa1d94f746defa1928926b84fb2596c06926c0405";

sol! {
    #[derive(Debug)]
    struct MarketParams { address loanToken; address collateralToken; address oracle; address irm; uint256 lltv; }
    struct MarketState { uint128 totalSupplyAssets; uint128 totalSupplyShares; uint128 totalBorrowAssets; uint128 totalBorrowShares; uint128 lastUpdate; uint128 fee; }
    interface Blue {
        function idToMarketParams(bytes32 id) external view returns (MarketParams);
        function market(bytes32 id) external view returns (MarketState);
        function position(bytes32 id, address user) external view returns (uint256 supplyShares, uint128 borrowShares, uint128 collateral);
        function feeRecipient() external view returns (address);
    }
    interface Irm { function borrowRateView(MarketParams params, MarketState state) external view returns (uint256); }
    interface FactoryV1 { function isMetaMorpho(address vault) external view returns (bool); }
    interface FactoryV2 { function isVaultV2(address vault) external view returns (bool); }
}

#[derive(Default)]
pub(super) struct Discovery {
    pub markets: Vec<(usize, B256)>,
    pub vaults: Vec<VaultSpec>,
}

impl Evm {
    pub(super) fn has_configured_morpho(&self) -> bool {
        let protocols = &self.config.protocols;
        !protocols.morpho_market_ids.is_empty() || !protocols.morpho_vault_addresses.is_empty()
    }

    pub(super) async fn configured_morpho(&self, block: &Block) -> Result<Discovery> {
        let mut inventory = Discovery::default();
        let mut vaults = BTreeMap::<String, BTreeSet<usize>>::new();
        for (index, wallet) in self.config.wallets.iter().enumerate() {
            if let Some((_, ids)) = self
                .config
                .protocols
                .morpho_market_ids
                .iter()
                .find(|(owner, _)| owner.eq_ignore_ascii_case(&wallet.address))
            {
                for id in ids {
                    inventory.markets.push((index, id.parse()?));
                }
            }
            if let Some((_, contracts)) = self
                .config
                .protocols
                .morpho_vault_addresses
                .iter()
                .find(|(owner, _)| owner.eq_ignore_ascii_case(&wallet.address))
            {
                for contract in contracts {
                    vaults
                        .entry(contract.to_ascii_lowercase())
                        .or_default()
                        .insert(index);
                }
            }
        }
        let mut calls = Vec::new();
        for contract in vaults.keys() {
            calls.extend(self.morpho_factory_calls(contract.parse()?)?);
        }
        let verified = self.multicall(&calls, block).await?;
        for ((contract, owners), results) in vaults
            .into_iter()
            .zip(verified.chunks_exact(self.morpho_factory_width()?))
        {
            let (v1, v2) = self.morpho_factory_membership(results)?;
            ensure!(
                v1 ^ v2,
                "Configured Morpho vault has no unique canonical factory"
            );
            let version = if v1 { 1 } else { 2 };
            let mut spec = VaultSpec::new(
                &contract,
                "Morpho Vaults",
                format!("Vault V{version} {}…{}", &contract[..8], &contract[38..]),
            );
            spec.trusted_underlying = false;
            spec.owners = Some(owners);
            inventory.vaults.push(spec);
        }
        Ok(inventory)
    }

    pub(super) fn morpho_chain_unsupported(&self, responses: &[serde_json::Value]) -> bool {
        !responses.is_empty()
            && responses.iter().all(|response| {
                response["data"].is_null()
                    && response["errors"].as_array().is_some_and(|errors| {
                        errors.len() == 1
                            && errors[0]["status"] == "BAD_USER_INPUT"
                            && errors[0]["message"].as_str()
                                == Some(
                                    format!("unsupported chainId \"{}\"", self.network.chain_id())
                                        .as_str(),
                                )
                    })
            })
    }

    fn morpho_factory_width(&self) -> Result<usize> {
        let width = usize::from(self.network.morpho_v1().is_some())
            + usize::from(self.network.morpho_legacy().is_some())
            + usize::from(self.network.morpho_v2().is_some());
        ensure!(
            width > 0,
            "Morpho vault factories are not configured on this network"
        );
        Ok(width)
    }

    fn morpho_factory_calls(&self, vault: Address) -> Result<Vec<crate::chains::evm::abi::Call3>> {
        let mut calls = Vec::new();
        for factory in [self.network.morpho_v1(), self.network.morpho_legacy()]
            .into_iter()
            .flatten()
        {
            calls.push(call(factory, FactoryV1::isMetaMorphoCall { vault })?);
        }
        if let Some(factory) = self.network.morpho_v2() {
            calls.push(call(factory, FactoryV2::isVaultV2Call { vault })?);
        }
        Ok(calls)
    }

    fn morpho_factory_membership(
        &self,
        values: &[crate::chains::evm::abi::CallResult],
    ) -> Result<(bool, bool)> {
        ensure!(
            values.len() == self.morpho_factory_width()?,
            "Incomplete Morpho factory checks"
        );
        let (v2, v1_values) = if self.network.morpho_v2().is_some() {
            let (value, v1_values) = values
                .split_last()
                .context("Missing Morpho V2 factory check")?;
            (decode::<FactoryV2::isVaultV2Call>(value)?, v1_values)
        } else {
            (false, values)
        };
        let mut v1 = false;
        for value in v1_values {
            v1 |= decode::<FactoryV1::isMetaMorphoCall>(value)?;
        }
        Ok((v1, v2))
    }

    pub(super) async fn discover_morpho_receipts(
        &self,
        read: &ProtocolRead,
        vaults: &mut Vec<VaultSpec>,
        block: &Block,
    ) -> Result<()> {
        let known: BTreeSet<_> = vaults.iter().map(|v| v.contract.as_str()).collect();
        let candidates: BTreeSet<_> = read
            .positions
            .iter()
            .flat_map(|p| &p.legs)
            .filter(|leg| {
                leg.mint != crate::chains::evm::abi::NATIVE_CURRENCY
                    && !known.contains(leg.mint.as_str())
            })
            .map(|leg| leg.mint.clone())
            .collect();
        let mut calls = Vec::new();
        for mint in &candidates {
            let vault = Address::from_str(mint)?;
            calls.extend(self.morpho_factory_calls(vault)?);
        }
        let results = self.multicall(&calls, block).await?;
        for (mint, values) in candidates
            .into_iter()
            .zip(results.chunks_exact(self.morpho_factory_width()?))
        {
            let (v1, v2) = self.morpho_factory_membership(values)?;
            if v1 || v2 {
                vaults.push(VaultSpec::new(
                    &mint,
                    "Morpho Vaults",
                    format!("Pledged/nested Morpho vault {mint}"),
                ));
            }
        }
        Ok(())
    }
    pub(super) async fn fetch_morpho_wallets(&self) -> Result<Vec<serde_json::Value>> {
        let v2_positions = if self.network.morpho_v2().is_some() {
            " vaultV2Positions{vault{address listed}}"
        } else {
            ""
        };
        crate::scheduling::try_ordered(4, (self.config.wallets.clone()).into_iter().map(|owner| async move {
            let query = format!(
                r#"{{userByAddress(chainId:{},address:"{}"){{address marketPositions{{market{{marketId}}}} vaultPositions{{vault{{address listed}}}}{v2_positions}}}}}"#,
                self.network.chain_id(), owner.address
            );
            self.http.json(self.http.client.post(&self.config.protocols.morpho_api_url)
                .json(&json!({"query":query}))).await
        })).await
    }

    pub(super) async fn discover_morpho(
        &self,
        block: &Block,
        responses: Vec<serde_json::Value>,
    ) -> Result<Discovery> {
        ensure!(
            responses.len() == self.config.wallets.len(),
            "Incomplete Morpho wallet discovery"
        );
        let vault_fields: &[(&str, u8)] = if self.network.morpho_v2().is_some() {
            &[("vaultPositions", 1), ("vaultV2Positions", 2)]
        } else {
            &[("vaultPositions", 1)]
        };
        let mut markets = BTreeSet::new();
        let mut vaults = BTreeMap::<String, (u8, bool, BTreeSet<usize>)>::new();
        for ((wallet, owner), value) in self.config.wallets.iter().enumerate().zip(responses) {
            ensure!(
                value.get("errors").is_none(),
                "Morpho discovery GraphQL errors"
            );
            let user = value
                .get("data")
                .and_then(|v| v.get("userByAddress"))
                .context("Missing Morpho user discovery")?;
            if user.is_null() {
                continue;
            }
            ensure!(
                user["address"]
                    .as_str()
                    .is_some_and(|v| v.eq_ignore_ascii_case(&owner.address)),
                "Morpho discovery wallet mismatch"
            );
            let positions = user["marketPositions"]
                .as_array()
                .context("Missing Morpho market inventory")?;
            ensure!(
                positions.len() <= self.config.protocols.max_positions_per_wallet,
                "Morpho market inventory exceeds configured limit"
            );
            for item in positions {
                let id = B256::from_str(
                    item["market"]["marketId"]
                        .as_str()
                        .context("Invalid Morpho market ID")?,
                )?;
                ensure!(
                    id != B256::ZERO && markets.insert((wallet, id)),
                    "Duplicate/zero Morpho market ID"
                );
            }
            for &(field, version) in vault_fields {
                let positions = user[field]
                    .as_array()
                    .context("Missing Morpho vault inventory")?;
                ensure!(
                    positions.len() <= self.config.protocols.max_positions_per_wallet,
                    "Morpho vault inventory exceeds configured limit"
                );
                for item in positions {
                    let contract = address(Address::from_str(
                        item["vault"]["address"]
                            .as_str()
                            .context("Invalid Morpho vault address")?,
                    )?);
                    let listed = item["vault"]["listed"]
                        .as_bool()
                        .context("Missing Morpho vault listing status")?;
                    vaults
                        .entry(contract)
                        .or_insert_with(|| (version, listed, BTreeSet::new()))
                        .2
                        .insert(wallet);
                }
            }
        }
        let mut calls = Vec::new();
        for contract in vaults.keys() {
            let vault = Address::from_str(contract)?;
            calls.extend(self.morpho_factory_calls(vault)?);
        }
        let verified = self.multicall(&calls, block).await?;
        let mut output = Discovery {
            markets: markets.into_iter().collect(),
            vaults: Vec::new(),
        };
        for ((contract, (version, listed, owners)), results) in vaults
            .into_iter()
            .zip(verified.chunks_exact(self.morpho_factory_width()?))
        {
            let (v1, v2) = self.morpho_factory_membership(results)?;
            let valid = if version == 1 { v1 } else { v2 };
            ensure!(valid, "Morpho vault is outside the canonical factory");
            let mut spec = VaultSpec::new(
                &contract,
                "Morpho Vaults",
                format!("Vault V{version} {}…{}", &contract[..8], &contract[38..]),
            );
            // Unlisted vault identities may still be inspected, but their
            // underlying remains subject to the existing token acceptance policy.
            spec.trusted_underlying = listed;
            spec.owners = Some(owners);
            output.vaults.push(spec);
        }
        Ok(output)
    }

    pub(super) async fn read_morpho_markets(
        &self,
        inventory: &[(usize, B256)],
        block: &Block,
        registry: &mut Registry,
    ) -> Result<ProtocolRead> {
        if inventory.is_empty() {
            return Ok(ProtocolRead::default());
        }
        let ids: BTreeSet<_> = inventory.iter().map(|(_, id)| *id).collect();
        let core = self
            .network
            .morpho_core()
            .context("Morpho Blue is not configured on this network")?;
        let mut calls = vec![call(core, Blue::feeRecipientCall {})?];
        for id in &ids {
            calls.push(call(core, Blue::idToMarketParamsCall { id: *id })?);
            calls.push(call(core, Blue::marketCall { id: *id })?);
        }
        for (wallet, id) in inventory {
            calls.push(call(
                core,
                Blue::positionCall {
                    id: *id,
                    user: Address::from_str(&self.config.wallets[*wallet].address)?,
                },
            )?);
        }
        let mut results = self.multicall(&calls, block).await?.into_iter();
        let fee_recipient = decode::<Blue::feeRecipientCall>(
            &results.next().context("Missing Morpho fee recipient")?,
        )?;
        let mut markets = BTreeMap::new();
        calls.clear();
        for id in ids {
            let params = decode::<Blue::idToMarketParamsCall>(
                &results.next().context("Missing Morpho market parameters")?,
            )?;
            let state = decode::<Blue::marketCall>(
                &results.next().context("Missing Morpho market state")?,
            )?;
            ensure!(
                keccak256(params.abi_encode()) == id
                    && state.lastUpdate != 0
                    && state.lastUpdate <= block.timestamp as u128,
                "Invalid Morpho market identity/time"
            );
            ensure!(
                params.loanToken != Address::ZERO
                    && params.lltv <= U256::from(1_000_000_000_000_000_000_u64),
                "Invalid Morpho market assets/LLTV"
            );
            if params.irm != Address::ZERO && state.lastUpdate < block.timestamp as u128 {
                calls.push(call(
                    &address(params.irm),
                    Irm::borrowRateViewCall {
                        params: params.clone(),
                        state: state.clone(),
                    },
                )?);
            }
            markets.insert(id, (params, state));
        }
        let mut rates = self.multicall(&calls, block).await?.into_iter();
        let mut accrued = BTreeMap::new();
        for (id, (params, state)) in &markets {
            let rate = if params.irm != Address::ZERO && state.lastUpdate < block.timestamp as u128
            {
                decode::<Irm::borrowRateViewCall>(
                    &rates.next().context("Missing Morpho interest rate")?,
                )?
            } else {
                U256::ZERO
            };
            accrued.insert(*id, accrue(state, rate, block.timestamp)?);
        }
        let mut output = ProtocolRead::default();
        for ((wallet, id), result) in inventory.iter().zip(results) {
            let balance = decode::<Blue::positionCall>(&result)?;
            let (params, state) = &markets[id];
            let (supply_assets, supply_shares, borrow_assets, fee_shares) = accrued[id];
            let mut held = balance.supplyShares;
            if Address::from_str(&self.config.wallets[*wallet].address)? == fee_recipient {
                held = held
                    .checked_add(fee_shares)
                    .context("Morpho fee share overflow")?;
            }
            let supply = mul_div(
                held,
                supply_assets + U256::from(1),
                supply_shares + U256::from(1_000_000),
                false,
            )?;
            let debt = mul_div(
                U256::from(balance.borrowShares),
                borrow_assets + U256::from(1),
                U256::from(state.totalBorrowShares) + U256::from(1_000_000),
                true,
            )?;
            let loan = address(params.loanToken);
            let collateral = address(params.collateralToken);
            registry.recognize(&loan, "Morpho loan asset", false);
            // Supply-only idle markets can deliberately have no collateral
            // token. A zero address is not an ERC-20 or a native ETH balance.
            ensure!(
                params.collateralToken != Address::ZERO || balance.collateral == 0,
                "Morpho position has collateral without a collateral token"
            );
            if params.collateralToken != Address::ZERO {
                registry.recognize(&collateral, "Morpho collateral", false);
            }
            let mut position = ProtocolPosition::new(
                *wallet,
                "Morpho Blue",
                format!("{id:#x}"),
                format!(
                    "Market {}…{}",
                    &format!("{id:#x}")[..10],
                    &format!("{id:#x}")[60..]
                ),
            );
            position.add(&loan, supply, "deposit");
            position.add(&collateral, U256::from(balance.collateral), "collateral");
            position.add(&loan, debt, "debt");
            position.accounts = vec![
                core.into(),
                loan,
                collateral,
                address(params.irm),
                address(params.oracle),
            ];
            position.details = format!(
                "Morpho Blue market {id:#x} · quantities at block {}. Interest uses the market IRM at that block and Morpho's Taylor/virtual-share rounding; borrow assets round up. External Merkl rewards are excluded. {}",
                block.number,
                if !self.has_configured_morpho() {
                    "Inventory is discovered via Morpho's API and can lag new positions."
                } else {
                    "Coverage is limited to the configured market IDs."
                }
            );
            position.liquidation_ltv = crate::chains::evm::abi::amount(params.lltv, 18).ok();
            if !position.legs.is_empty() {
                output.positions.push(position);
            }
        }
        Ok(output)
    }
}

/// Project stored totals exactly as Blue does, including protocol fee dilution.
pub fn accrue(state: &MarketState, rate: U256, timestamp: u64) -> Result<(U256, U256, U256, U256)> {
    ensure!(
        state.lastUpdate <= timestamp as u128,
        "Morpho market time is in the future"
    );
    let wad = U256::from(1_000_000_000_000_000_000_u64);
    let first = rate
        .checked_mul(U256::from(timestamp as u128 - state.lastUpdate))
        .context("Morpho rate overflow")?;
    let second = mul_div(first, first, wad * U256::from(2), false)?;
    let third = mul_div(second, first, wad * U256::from(3), false)?;
    let growth = first
        .checked_add(second)
        .and_then(|v| v.checked_add(third))
        .context("Morpho interest overflow")?;
    let interest = mul_div(U256::from(state.totalBorrowAssets), growth, wad, false)?;
    let supplied = U256::from(state.totalSupplyAssets)
        .checked_add(interest)
        .context("Morpho supplied overflow")?;
    let borrowed = U256::from(state.totalBorrowAssets)
        .checked_add(interest)
        .context("Morpho borrowed overflow")?;
    let fee = mul_div(interest, U256::from(state.fee), wad, false)?;
    ensure!(fee <= interest, "Invalid Morpho fee");
    let fee_shares = mul_div(
        fee,
        U256::from(state.totalSupplyShares) + U256::from(1_000_000),
        supplied - fee + U256::from(1),
        false,
    )?;
    let shares = U256::from(state.totalSupplyShares)
        .checked_add(fee_shares)
        .context("Morpho supply share overflow")?;
    ensure!(
        [supplied, borrowed, shares]
            .into_iter()
            .all(|v| v <= U256::from(u128::MAX)),
        "Morpho totals exceed uint128"
    );
    Ok((supplied, shares, borrowed, fee_shares))
}
