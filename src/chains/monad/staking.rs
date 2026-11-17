//! Current native delegations join the ordinary hash-pinned EVM collection.
//! Withdrawal and exited-validator coverage is explicitly incomplete.
pub mod abi;
mod discovery;

use self::abi::Staking;
use super::deployments::STAKING;
use crate::chains::evm::{
    Evm,
    abi::NATIVE_CURRENCY,
    protocols::{ProtocolPosition, ProtocolRead, call, decode},
    rpc::Block,
};
use alloy_primitives::{Address, U256};
use anyhow::{Result, ensure};
use std::str::FromStr;

pub(in crate::chains) async fn read(engine: &Evm, block: &Block) -> Result<ProtocolRead> {
    let mut read = ProtocolRead::default();
    if engine
        .filter
        .ignore
        .iter()
        .any(|mint| mint == NATIVE_CURRENCY)
    {
        return Ok(read);
    }
    read.notices.push("Native MON staking coverage incomplete: current delegations and their rewards are tracked. Pending withdrawals and rewards for fully exited validators are not discovered and are excluded from this partial total.".into());
    let mut validators = Vec::new();
    for configured in &engine.config.wallets {
        validators.push(
            discovery::validators(engine, block, Address::from_str(&configured.address)?).await?,
        );
    }
    if validators.iter().all(Vec::is_empty) {
        return Ok(read);
    }
    let epoch = engine
        .multicall(&[call(STAKING, Staking::getEpochCall {})?], block)
        .await?;
    let epoch = decode::<Staking::getEpochCall>(&epoch[0])?;
    for (index, (configured, validators)) in
        engine.config.wallets.iter().zip(validators).enumerate()
    {
        let owner = Address::from_str(&configured.address)?;
        let calls = validators
            .iter()
            .map(|id| {
                call(
                    STAKING,
                    Staking::getDelegatorCall {
                        validatorId: *id,
                        delegator: owner,
                    },
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let values = engine.multicall(&calls, block).await?;
        for (validator, value) in validators.iter().zip(values) {
            let value = decode::<Staking::getDelegatorCall>(&value)?;
            ensure!(
                (value.deltaStake == U256::ZERO || value.deltaEpoch > 0)
                    && (value.nextDeltaStake == U256::ZERO || value.nextDeltaEpoch > 0),
                "Monad pending stake lacks an activation epoch"
            );
            let mut position = ProtocolPosition::new(
                index,
                "Native staking",
                format!("validator:{validator}"),
                format!("MON stake · validator {validator}"),
            );
            position.accounts = vec![configured.address.clone(), STAKING.into()];
            position.add(NATIVE_CURRENCY, value.stake, "staked");
            position.add(NATIVE_CURRENCY, value.deltaStake, "pending stake");
            position.add(NATIVE_CURRENCY, value.nextDeltaStake, "pending stake");
            position.add(NATIVE_CURRENCY, value.unclaimedRewards, "unclaimed rewards");
            if position.legs.is_empty() {
                continue;
            }
            position.details = format!(
                "Native MON staking precompile {STAKING} · delegator {} · validator {validator}\nEpoch {} · epoch delay {}. Exact wei: active {}; pending {} at epoch {}; pending {} at epoch {}; unclaimed rewards {}. getDelegator updates epoch transitions and accrued rewards inside the read simulation. These disjoint claims are counted once, separately from liquid MON. Reward accumulators are not token amounts. Validator commission is already reflected in reported delegator rewards. Coverage is limited to current delegations; withdrawal claims and exited-validator rewards are not included.",
                configured.address,
                epoch.epoch,
                epoch.inEpochDelayPeriod,
                value.stake,
                value.deltaStake,
                value.deltaEpoch,
                value.nextDeltaStake,
                value.nextDeltaEpoch,
                value.unclaimedRewards,
            );
            read.positions.push(position);
        }
    }
    Ok(read)
}
