//! Independent protocol branches own their learned token identities. Only the
//! reader that owns a session field may replace it at the successful join.
use super::{
    ProtocolRead,
    vaults::{self, VaultSpec},
};
use crate::{
    chains::evm::{
        Evm,
        bootstrap::Registry,
        network::Network,
        reconciliation::{SessionDiscovery, WalletActivity},
        rpc::Block,
    },
    model::TokenTrust,
    scheduling::Dag,
};
use anyhow::Result;

#[derive(Clone, Copy)]
enum Reader {
    Venus,
    Neverland,
    Curvance,
    Fluid,
    Compound,
    Pancake,
    UniswapV3,
    UniswapV2,
    Morpho,
    NativeStaking,
    Gmx,
    UniswapV4,
    Aave,
}
struct Output {
    read: ProtocolRead,
    vaults: Vec<VaultSpec>,
    registry: Registry,
    discovery: Option<SessionDiscovery>,
}
impl Reader {
    fn enabled(self, evm: &Evm) -> bool {
        let p = &evm.config.protocols;
        match self {
            Self::Venus => p.venus,
            Self::Neverland => p.neverland,
            Self::Curvance => p.curvance,
            Self::Fluid => p.fluid,
            Self::Compound => p.compound_v3,
            Self::Pancake => p.pancakeswap_v3,
            Self::UniswapV3 => p.uniswap_v3,
            Self::UniswapV2 => !p.uniswap_v2_pairs.is_empty(),
            Self::Morpho => p.morpho,
            Self::NativeStaking => p.monad_staking,
            Self::Gmx => p.gmx,
            Self::UniswapV4 => p.uniswap_v4,
            // Ethereum first needs indexed receipt identities. Other networks
            // use direct canonical receipt checks and can start immediately.
            Self::Aave => evm.network != Network::Ethereum && (p.aave || p.neverland || p.spark),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Venus => "Venus",
            Self::Neverland => "Neverland wrappers",
            Self::Curvance => "Curvance",
            Self::Fluid => "Fluid",
            Self::Compound => "Compound III",
            Self::Pancake => "PancakeSwap v3",
            Self::UniswapV3 => "Uniswap v3",
            Self::UniswapV2 => "Uniswap v2",
            Self::Morpho => "Morpho",
            Self::NativeStaking => "Native MON staking",
            Self::Gmx => "GMX",
            Self::UniswapV4 => "Uniswap v4",
            Self::Aave => "Aave",
        }
    }
    async fn run(
        self,
        evm: &Evm,
        block: &Block,
        mut registry: Registry,
        discovery: &SessionDiscovery,
        activity: &[WalletActivity],
    ) -> Result<Output> {
        let mut vaults = Vec::new();
        let mut changed = None;
        let read = match self {
            Self::Venus => evm.read_venus(block, &mut registry).await?,
            Self::Neverland => {
                vaults = evm.discover_neverland_wrappers(block).await?;
                ProtocolRead::default()
            }
            Self::Curvance => {
                let read = evm.read_curvance(block, &mut registry).await?;
                vaults = evm.curvance_optimizer_vaults(block).await?;
                read
            }
            Self::Fluid => {
                let (read, discovered) = evm.read_fluid(block, &mut registry).await?;
                vaults = discovered;
                read
            }
            Self::Compound => evm.read_compound(block, &mut registry).await?,
            Self::Pancake => evm.read_pancakeswap_v3(block, &mut registry).await?,
            Self::UniswapV3 => evm.read_uniswap_v3(block, &mut registry).await?,
            Self::UniswapV2 => evm.read_uniswap_v2(block, &mut registry).await?,
            Self::Morpho if evm.has_configured_morpho() => {
                let inventory = evm.configured_morpho(block).await?;
                vaults = inventory.vaults;
                let mut read = evm
                    .read_morpho_markets(&inventory.markets, block, &mut registry)
                    .await?;
                read.notices.push("Morpho coverage limited to configured markets and vaults. Other holdings are unknown.".into());
                read
            }
            Self::Morpho => {
                let hints = evm.fetch_morpho_wallets().await?;
                if evm.morpho_chain_unsupported(&hints)
                    && !evm
                        .bootstrap_state
                        .morpho_inventory_seen
                        .load(std::sync::atomic::Ordering::Relaxed)
                {
                    let mut read = ProtocolRead::default();
                    read.notices.push(format!("Morpho discovery unavailable: the configured API does not index chain {}. Morpho positions are unknown; no complete Morpho total can be reported. Configure a provider supporting this network. Other validated readers remain available.", evm.network.chain_id()));
                    read
                } else {
                    let inventory = evm.discover_morpho(block, hints).await?;
                    evm.bootstrap_state
                        .morpho_inventory_seen
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    vaults = inventory.vaults;
                    evm.read_morpho_markets(&inventory.markets, block, &mut registry)
                        .await?
                }
            }
            Self::NativeStaking => crate::chains::monad::staking::read(evm, block).await?,
            Self::Gmx => {
                let mut session = discovery.clone();
                let read = evm
                    .read_gmx_pools(block, &mut registry, &mut session)
                    .await?;
                changed = Some(session);
                read
            }
            Self::UniswapV4 => {
                let mut session = discovery.clone();
                let inventory = evm.prepare_v4_inventory(block, &session, activity).await?;
                let inventory = evm.discover_v4_inventory(inventory).await?;
                let read = evm
                    .read_uniswap_v4(block, &mut registry, &mut session, inventory)
                    .await?;
                changed = Some(session);
                read
            }
            Self::Aave => evm.read_aave(block, &mut registry, discovery).await?,
        };
        Ok(Output {
            read,
            vaults,
            registry,
            discovery: changed,
        })
    }
}

impl Evm {
    pub(super) async fn read_independent_protocols(
        &self,
        block: &Block,
        registry: &mut Registry,
        discovery: &mut SessionDiscovery,
        activity: &[WalletActivity],
    ) -> Result<(ProtocolRead, Vec<VaultSpec>)> {
        let mut dag = Dag::new();
        let mut outputs = Vec::new();
        for reader in [
            Reader::Venus,
            Reader::Neverland,
            Reader::Curvance,
            Reader::Fluid,
            Reader::Compound,
            Reader::Pancake,
            Reader::UniswapV3,
            Reader::UniswapV2,
            Reader::Morpho,
            Reader::NativeStaking,
            Reader::Gmx,
            Reader::UniswapV4,
            Reader::Aave,
        ] {
            if reader.enabled(self) {
                let node = dag.task(
                    reader.name(),
                    reader.run(self, block, registry.clone(), discovery, activity),
                );
                outputs.push((reader, node));
            }
        }
        dag.run().await?;
        let mut result = ProtocolRead::default();
        let mut vaults =
            vaults::static_vaults(self.config.protocols.spark, self.config.protocols.maple);
        // Deterministic merges never replace a whole session with one branch's
        // stale copy. Current quantities are not stored in these identity caches.
        for (reader, node) in outputs {
            let output = node.take()?;
            for (address, token) in output.registry.tokens {
                registry.recognize(&address, &token.symbol, token.trust == TokenTrust::Verified);
            }
            if let Some(session) = output.discovery {
                match reader {
                    Reader::Gmx => discovery.gmx_catalog = session.gmx_catalog,
                    Reader::UniswapV4 => discovery.uniswap_v4_ids = session.uniswap_v4_ids,
                    _ => unreachable!("Only GMX and v4 own independent session fields"),
                }
            }
            result.extend(output.read);
            vaults.extend(output.vaults);
        }
        Ok((result, vaults))
    }
}
