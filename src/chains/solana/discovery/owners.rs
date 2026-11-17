//! Wallet authority scans need no token inventory. Start them immediately and
//! share their results with the later receipt and dependency stages.
use super::super::{
    Solana,
    protocols::{
        lending::{LendingPlan, project0},
        lp::{
            Accounts, DiscoveredPosition,
            accounts::{DLMM, PositionState, Protocol, discriminator},
        },
        positions::{Plan, jup_staking, kamino_liquidity, save, stake},
    },
};
use anyhow::Result;
use serde_json::{Value, json};

pub(crate) struct OwnedPositions {
    pub accounts: Accounts,
    pub slot: u64,
    pub liquidity: Vec<DiscoveredPosition>,
    pub lending: Vec<LendingPlan>,
    pub positions: Vec<Plan>,
    pub farm_users: Vec<String>,
}

enum OwnerScan {
    Dlmm,
    Project0,
    Stake,
    Save,
    KaminoFarm,
}

fn discriminator_filter(name: &str) -> Value {
    json!({"memcmp":{"offset":0,"bytes":bs58::encode(discriminator(name)).into_string()}})
}
fn owner_filter(offset: usize, wallet: &str) -> Value {
    json!({"memcmp":{"offset":offset,"bytes":wallet}})
}

impl Solana {
    pub(crate) async fn discover_owner_positions(
        &self,
        minimum_slot: u64,
    ) -> Result<OwnedPositions> {
        self.scan_owner_positions(minimum_slot, false).await
    }

    // The direct LP reader uses the same DLMM scan without enabling lending.
    pub(crate) async fn discover_dlmm_positions(
        &self,
        minimum_slot: u64,
    ) -> Result<OwnedPositions> {
        self.scan_owner_positions(minimum_slot, true).await
    }

    async fn scan_owner_positions(
        &self,
        minimum_slot: u64,
        only_dlmm: bool,
    ) -> Result<OwnedPositions> {
        let mut jobs = Vec::new();
        for wallet in &self.config.wallets {
            let owner = &wallet.address;
            if self.config.liquidity.enabled && self.config.liquidity.meteora {
                jobs.push((
                    OwnerScan::Dlmm,
                    DLMM.to_owned(),
                    vec![discriminator_filter("PositionV2"), owner_filter(40, owner)],
                ));
            }
            if only_dlmm {
                continue;
            }
            if self.config.lending.project0 {
                jobs.push((
                    OwnerScan::Project0,
                    project0::PROGRAM.to_owned(),
                    vec![
                        discriminator_filter("MarginfiAccount"),
                        owner_filter(40, owner),
                    ],
                ));
            }
            if self.config.native_stake {
                jobs.push((
                    OwnerScan::Stake,
                    stake::PROGRAM.to_owned(),
                    vec![json!({"dataSize":200}), owner_filter(44, owner)],
                ));
            }
            if self.config.lending.save {
                jobs.push((
                    OwnerScan::Save,
                    save::PROGRAM.to_owned(),
                    vec![json!({"dataSize":1300}), owner_filter(42, owner)],
                ));
            }
            if self.config.liquidity.enabled && self.config.liquidity.kamino {
                jobs.push((
                    OwnerScan::KaminoFarm,
                    kamino_liquidity::FARMS.to_owned(),
                    vec![discriminator_filter("UserState"), owner_filter(48, owner)],
                ));
            }
        }
        let replies = crate::scheduling::unordered(
            4,
            (jobs)
                .into_iter()
                .map(|(kind, program, filters)| async move {
                    Ok::<_, anyhow::Error>((
                        kind,
                        self.program_accounts(&program, filters, minimum_slot)
                            .await?,
                    ))
                }),
        )
        .await;
        let mut result = OwnedPositions {
            accounts: Accounts::new(),
            slot: minimum_slot,
            liquidity: Vec::new(),
            lending: Vec::new(),
            positions: Vec::new(),
            farm_users: Vec::new(),
        };
        for reply in replies {
            let (kind, (accounts, slot)) = reply?;
            result.slot = result.slot.max(slot);
            for (address, account) in &accounts {
                match kind {
                    OwnerScan::Dlmm => {
                        let state = PositionState::parse(Protocol::Dlmm, DLMM, account)?;
                        result.liquidity.push(DiscoveredPosition {
                            protocol: Protocol::Dlmm,
                            program: DLMM.into(),
                            address: address.clone(),
                            pool: state.pool,
                            receipt: None,
                            bundle: None,
                        });
                    }
                    OwnerScan::Project0 => result.lending.push(LendingPlan::Project0 {
                        address: address.clone(),
                    }),
                    OwnerScan::Stake => result.positions.push(Plan::Stake {
                        address: address.clone(),
                    }),
                    OwnerScan::Save => result.positions.push(Plan::SaveObligation {
                        address: address.clone(),
                    }),
                    OwnerScan::KaminoFarm => result.farm_users.push(address.clone()),
                }
            }
            result.accounts.extend(accounts);
        }
        if self.config.jup_staking && !only_dlmm {
            for wallet in &self.config.wallets {
                result.positions.push(Plan::JupStaking {
                    address: jup_staking::escrow_key(&wallet.address)?,
                });
            }
        }
        result.farm_users.sort();
        result.farm_users.dedup();
        Ok(result)
    }
}
