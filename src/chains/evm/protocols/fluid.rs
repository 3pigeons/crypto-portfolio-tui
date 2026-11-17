//! Fluid's canonical resolvers apply interest and liquidation adjustments at B.
//! DEX shares expand into actual collateral/debt tokens, never imaginary reserves.
use super::{
    ProtocolPosition, ProtocolRead, address, call, decode, fluid_abi::*, math::mul_div,
    vaults::VaultSpec,
};
use crate::chains::evm::{
    Evm,
    abi::{ERC20, NATIVE_CURRENCY},
    bootstrap::Registry,
    rpc::Block,
};
use alloy_primitives::{Address, U256};
use alloy_sol_types::sol;
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};

pub const LENDING_RESOLVER: &str = "0x48d32f49afeaec7ae66ad7b9264f446fc11a1569";
pub const VAULT_RESOLVER: &str = "0x6943ed9e53e3713bf24a92016984254311772f1a";
pub const VAULT_FACTORY: &str = "0x324c5dc1fc42c7a4d43d92df1eba58a54d13bf2d";
pub const DEX_RESOLVER: &str = "0x11d80cff056cef4f9e6d23da8672fe9873e5cc07";
pub const RESERVES_RESOLVER: &str = "0x05bd8269a20c472b148246de20e6852091bf16ff";

sol! {
    interface DexTokens { function getPoolTokens(address pool_) external view returns (address token0_, address token1_); }
}

pub fn decode_shares(raw: U256) -> Result<U256> {
    let encoded = ((raw >> 1_usize) & U256::from(u64::MAX)).to::<u64>();
    let exponent = (encoded & 255) as usize;
    let coefficient = U256::from(encoded >> 8);
    let value = coefficient
        .checked_shl(exponent)
        .context("Fluid share exponent overflow")?;
    ensure!(
        value >> exponent == coefficient,
        "Fluid share amount overflow"
    );
    Ok(value)
}

fn token(value: Address) -> String {
    if value == Address::ZERO {
        NATIVE_CURRENCY.into()
    } else {
        address(value)
    }
}

impl Evm {
    pub(super) async fn read_fluid(
        &self,
        block: &Block,
        registry: &mut Registry,
    ) -> Result<(ProtocolRead, Vec<VaultSpec>)> {
        let mut calls = vec![
            call(LENDING_RESOLVER, LendingResolver::getAllFTokensCall {})?,
            call(VAULT_RESOLVER, VaultResolver::FACTORYCall {})?,
            call(DEX_RESOLVER, DexResolver::getAllDexAddressesCall {})?,
        ];
        for wallet in &self.config.wallets {
            calls.push(call(
                VAULT_FACTORY,
                ERC20::balanceOfCall {
                    wallet: Address::from_str(&wallet.address)?,
                },
            )?);
            calls.push(call(
                VAULT_RESOLVER,
                VaultResolver::positionsByUserCall {
                    user_: Address::from_str(&wallet.address)?,
                },
            )?);
        }
        let mut roots = self.multicall(&calls, block).await?.into_iter();
        let f_tokens = decode::<LendingResolver::getAllFTokensCall>(
            &roots.next().context("Missing Fluid lending directory")?,
        )?;
        ensure!(
            f_tokens.len() <= 2048,
            "Fluid lending directory is unexpectedly large"
        );
        ensure!(
            address(decode::<VaultResolver::FACTORYCall>(
                &roots.next().context("Missing Fluid factory")?
            )?) == VAULT_FACTORY,
            "Fluid vault factory mismatch"
        );
        let dexes = decode::<DexResolver::getAllDexAddressesCall>(
            &roots.next().context("Missing Fluid DEX directory")?,
        )?;
        ensure!(
            dexes.len() <= 2048,
            "Fluid DEX directory is unexpectedly large"
        );
        let mut known_dexes: BTreeSet<_> = dexes.into_iter().collect();
        ensure!(
            !known_dexes.contains(&Address::ZERO),
            "Zero Fluid DEX address"
        );
        let mut output = ProtocolRead::default();
        output.receipts.insert(VAULT_FACTORY.into());
        let vaults = f_tokens
            .into_iter()
            .map(|contract| {
                VaultSpec::new(
                    address(contract),
                    "Fluid Lending",
                    format!("fToken {contract:#x}"),
                )
            })
            .collect();
        let mut pending = Vec::new();
        let mut dex_requests = BTreeSet::new();
        for (wallet, owner) in self.config.wallets.iter().enumerate() {
            let count =
                decode::<ERC20::balanceOfCall>(&roots.next().context("Missing Fluid NFT count")?)?;
            ensure!(
                count <= U256::from(self.config.protocols.max_positions_per_wallet),
                "Fluid NFT count exceeds configured limit"
            );
            let states = decode::<VaultResolver::positionsByUserCall>(
                &roots.next().context("Missing Fluid vault positions")?,
            )?;
            ensure!(
                states.userPositions_.len() == states.vaultsData_.len()
                    && U256::from(states.userPositions_.len()) == count,
                "Incomplete Fluid position enumeration"
            );
            let mut ids = BTreeSet::new();
            for (position, vault) in states.userPositions_.into_iter().zip(states.vaultsData_) {
                ensure!(
                    address(position.owner) == owner.address && ids.insert(position.nftId),
                    "Fluid position ownership/ID mismatch"
                );
                ensure!(
                    address(vault.constantVariables.factory) == VAULT_FACTORY
                        && vault.vault != Address::ZERO,
                    "Fluid vault identity mismatch"
                );
                if vault.isSmartCol {
                    dex_requests.insert(vault.constantVariables.supply);
                }
                if vault.isSmartDebt {
                    dex_requests.insert(vault.constantVariables.borrow);
                }
                pending.push((wallet, position, vault));
            }
        }
        // Direct DEX balances are share records, not ERC-20 LP balances.
        calls.clear();
        for dex in &known_dexes {
            for wallet in &self.config.wallets {
                let user_ = Address::from_str(&wallet.address)?;
                calls.push(call(
                    DEX_RESOLVER,
                    DexResolver::getUserSupplyDataRawCall { dex_: *dex, user_ },
                )?);
                calls.push(call(
                    DEX_RESOLVER,
                    DexResolver::getUserBorrowDataRawCall { dex_: *dex, user_ },
                )?);
            }
        }
        let mut shares = self.multicall(&calls, block).await?.into_iter();
        let mut direct = Vec::new();
        for dex in &known_dexes {
            for wallet in 0..self.config.wallets.len() {
                let supply = decode_shares(decode::<DexResolver::getUserSupplyDataRawCall>(
                    &shares.next().context("Missing Fluid DEX supply")?,
                )?)?;
                let debt = decode_shares(decode::<DexResolver::getUserBorrowDataRawCall>(
                    &shares.next().context("Missing Fluid DEX debt")?,
                )?)?;
                if supply != U256::ZERO || debt != U256::ZERO {
                    direct.push((wallet, *dex, supply, debt));
                    dex_requests.insert(*dex);
                }
            }
        }
        ensure!(
            dex_requests.iter().all(|dex| known_dexes.contains(dex)),
            "Fluid vault refers to an unknown DEX"
        );
        known_dexes.clear();
        calls.clear();
        for dex in &dex_requests {
            calls.push(call(
                DEX_RESOLVER,
                DexResolver::getDexStateCall { dex_: *dex },
            )?);
            calls.push(call(
                RESERVES_RESOLVER,
                DexTokens::getPoolTokensCall { pool_: *dex },
            )?);
        }
        let mut results = self.multicall(&calls, block).await?.into_iter();
        let mut dex_states = BTreeMap::new();
        for dex in dex_requests {
            let state = decode::<DexResolver::getDexStateCall>(
                &results.next().context("Missing Fluid DEX state")?,
            )?;
            let tokens = decode::<DexTokens::getPoolTokensCall>(
                &results.next().context("Missing Fluid DEX tokens")?,
            )?;
            ensure!(
                tokens.token0_ != tokens.token1_,
                "Duplicate Fluid DEX token"
            );
            dex_states.insert(dex, (state, [token(tokens.token0_), token(tokens.token1_)]));
        }
        for (wallet, raw, vault) in pending {
            let mut position = ProtocolPosition::new(
                wallet,
                "Fluid Vaults",
                raw.nftId.to_string(),
                format!(
                    "Vault {} · NFT {}",
                    vault.constantVariables.vaultId, raw.nftId
                ),
            );
            if vault.isSmartCol {
                add_dex(
                    &mut position,
                    &dex_states[&vault.constantVariables.supply],
                    raw.supply,
                    false,
                )?;
            } else {
                position.add(
                    token(vault.constantVariables.supplyToken.token0),
                    raw.supply,
                    "collateral",
                );
            }
            if vault.isSmartDebt {
                add_dex(
                    &mut position,
                    &dex_states[&vault.constantVariables.borrow],
                    raw.borrow,
                    true,
                )?;
            } else {
                position.add(
                    token(vault.constantVariables.borrowToken.token0),
                    raw.borrow,
                    "debt",
                );
            }
            position.accounts = vec![
                VAULT_RESOLVER.into(),
                address(vault.vault),
                VAULT_FACTORY.into(),
            ];
            position.details = format!(
                "Fluid NFT {} · vault {} · current resolver balances after interest, dust debt and liquidation adjustment. Smart collateral/debt shares are expanded into actual token quantities. Liquidated: {}. External incentives excluded.",
                raw.nftId, vault.vault, raw.isLiquidated
            );
            position.liquidation_ltv = Some(
                rust_decimal::Decimal::from(vault.configs.liquidationThreshold)
                    / rust_decimal::Decimal::from(10000),
            );
            if !position.legs.is_empty() {
                output.positions.push(position);
            }
        }
        for (wallet, dex, supply, debt) in direct {
            let mut position =
                ProtocolPosition::new(wallet, "Fluid DEX", address(dex), format!("DEX {dex:#x}"));
            add_dex(&mut position, &dex_states[&dex], supply, false)?;
            add_dex(&mut position, &dex_states[&dex], debt, true)?;
            position.accounts = vec![DEX_RESOLVER.into(), address(dex)];
            position.details="Direct Fluid DEX supply and debt shares, expanded using the canonical resolver's token amounts per share at the snapshot block. Imaginary reserves are excluded.".into();
            output.positions.push(position);
        }
        for leg in output.positions.iter().flat_map(|p| &p.legs) {
            if leg.mint != NATIVE_CURRENCY {
                registry.recognize(&leg.mint, "Fluid asset", true);
            }
        }
        Ok((output, vaults))
    }
}

fn add_dex(
    position: &mut ProtocolPosition,
    (state, tokens): &(DexDexState, [String; 2]),
    shares: U256,
    debt: bool,
) -> Result<()> {
    if shares == U256::ZERO {
        return Ok(());
    }
    let amounts = if debt {
        [state.token0PerBorrowShare, state.token1PerBorrowShare]
    } else {
        [state.token0PerSupplyShare, state.token1PerSupplyShare]
    };
    ensure!(
        amounts.iter().any(|v| *v != U256::ZERO),
        "Fluid DEX resolver returned no reserves for a nonzero claim"
    );
    let total = if debt {
        state.totalBorrowShares
    } else {
        state.totalSupplyShares
    };
    ensure!(
        total != U256::ZERO && shares <= total,
        "Invalid Fluid DEX share supply"
    );
    for (token, per_share) in tokens.iter().zip(amounts) {
        let amount = mul_div(
            shares,
            per_share,
            U256::from(1_000_000_000_000_000_000_u64),
            debt,
        )?;
        position.add(token, amount, if debt { "debt" } else { "collateral" });
    }
    Ok(())
}
