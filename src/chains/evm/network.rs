//! Explicit network identities and deployment selection. A chain name never
//! implicitly changes an RPC endpoint's chain ID or a contract's deployment.
use super::protocols::{aave, compound, morpho, uniswap, uniswap_v4};
use crate::chains::{
    arbitrum::deployments as arbitrum, avalanche::deployments as avalanche,
    base::deployments as base, bsc::deployments as bsc, monad::deployments as monad,
    robinhood::deployments as robinhood,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Network {
    Ethereum,
    Arbitrum,
    Avalanche,
    Base,
    Monad,
    Bsc,
    Robinhood,
}

impl Network {
    /// Arbitrum's block.number is a parent-chain height. ArbSys reports the
    /// actual local block number used by RPC, scheduling and hash pinning.
    pub fn uses_arbitrum_block_numbers(self) -> bool {
        matches!(self, Self::Arbitrum | Self::Robinhood)
    }

    pub fn native_symbol(self) -> &'static str {
        match self {
            Self::Ethereum | Self::Base | Self::Arbitrum | Self::Robinhood => "ETH",
            Self::Monad => "MON",
            Self::Bsc => "BNB",
            Self::Avalanche => "AVAX",
        }
    }
    pub fn native_price_key(self) -> &'static str {
        match self {
            Self::Ethereum | Self::Base | Self::Arbitrum | Self::Robinhood => "coingecko:ethereum",
            Self::Monad => "coingecko:monad",
            Self::Bsc => "coingecko:binancecoin",
            Self::Avalanche => "coingecko:avalanche-2",
        }
    }

    /// Conservative ranges for the default public RPCs. Base's free gateway
    /// can reject wider ranges with HTTP 400; Avalanche also limits ranges.
    pub fn wallet_log_range_size(self) -> u64 {
        match self {
            Self::Avalanche | Self::Base => 100,
            _ => 2000,
        }
    }

    pub fn token_price_namespace(self) -> &'static str {
        match self {
            Self::Avalanche => "avax",
            _ => self.slug(),
        }
    }

    pub fn morpho_core(self) -> Option<&'static str> {
        match self {
            Self::Avalanche => None,
            Self::Ethereum => Some(morpho::CORE),
            Self::Arbitrum => Some(arbitrum::MORPHO_CORE),
            Self::Base => Some(base::MORPHO_CORE),
            Self::Monad => Some(monad::MORPHO_CORE),
            Self::Bsc => Some(bsc::MORPHO_CORE),
            Self::Robinhood => Some(robinhood::MORPHO_CORE),
        }
    }
    pub fn chain_id(self) -> u64 {
        match self {
            Self::Ethereum => 1,
            Self::Arbitrum => 42161,
            Self::Avalanche => 43114,
            Self::Base => 8453,
            Self::Monad => 143,
            Self::Bsc => 56,
            Self::Robinhood => 4663,
        }
    }
    pub fn slug(self) -> &'static str {
        match self {
            Self::Ethereum => "ethereum",
            Self::Arbitrum => "arbitrum",
            Self::Avalanche => "avalanche",
            Self::Base => "base",
            Self::Monad => "monad",
            Self::Bsc => "bsc",
            Self::Robinhood => "robinhood",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Ethereum => "Ethereum",
            Self::Arbitrum => "Arbitrum One",
            Self::Avalanche => "Avalanche C-Chain",
            Self::Base => "Base",
            Self::Monad => "Monad",
            Self::Bsc => "BNB Smart Chain",
            Self::Robinhood => "Robinhood Chain",
        }
    }
    pub fn aave_markets(self) -> &'static [aave::Market] {
        match self {
            Self::Ethereum => aave::MARKETS,
            Self::Arbitrum => arbitrum::AAVE_MARKETS,
            Self::Avalanche => avalanche::AAVE_MARKETS,
            Self::Base => base::AAVE_MARKETS,
            Self::Monad => monad::AAVE_MARKETS,
            Self::Bsc => bsc::AAVE_MARKETS,
            Self::Robinhood => &[],
        }
    }
    pub fn neverland_markets(self) -> &'static [aave::Market] {
        match self {
            Self::Monad => monad::NEVERLAND_MARKETS,
            Self::Bsc | Self::Robinhood | Self::Arbitrum | Self::Avalanche => &[],
            Self::Ethereum | Self::Base => &[],
        }
    }
    pub fn compound_markets(self) -> &'static [compound::Market] {
        match self {
            Self::Ethereum => compound::MARKETS,
            Self::Arbitrum => arbitrum::COMPOUND_MARKETS,
            Self::Base => base::COMPOUND_MARKETS,
            Self::Monad | Self::Bsc | Self::Robinhood | Self::Avalanche => &[],
        }
    }
    pub fn v3_manager(self) -> &'static str {
        match self {
            Self::Ethereum => uniswap::V3_MANAGER,
            Self::Arbitrum => arbitrum::V3_MANAGER,
            Self::Avalanche => avalanche::V3_MANAGER,
            Self::Base => base::V3_MANAGER,
            Self::Monad => monad::V3_MANAGER,
            Self::Bsc => bsc::V3_MANAGER,
            Self::Robinhood => robinhood::V3_MANAGER,
        }
    }
    pub fn v3_factory(self) -> &'static str {
        match self {
            Self::Ethereum => uniswap::V3_FACTORY,
            Self::Arbitrum => arbitrum::V3_FACTORY,
            Self::Avalanche => avalanche::V3_FACTORY,
            Self::Base => base::V3_FACTORY,
            Self::Monad => monad::V3_FACTORY,
            Self::Bsc => bsc::V3_FACTORY,
            Self::Robinhood => robinhood::V3_FACTORY,
        }
    }
    pub fn v4_manager(self) -> &'static str {
        match self {
            Self::Ethereum => uniswap_v4::POSITION_MANAGER,
            Self::Arbitrum => arbitrum::V4_MANAGER,
            Self::Avalanche => avalanche::V4_MANAGER,
            Self::Base => base::V4_MANAGER,
            Self::Monad => monad::V4_MANAGER,
            Self::Bsc => bsc::V4_MANAGER,
            Self::Robinhood => robinhood::V4_MANAGER,
        }
    }
    pub fn v4_pool_manager(self) -> &'static str {
        match self {
            Self::Ethereum => uniswap_v4::POOL_MANAGER,
            Self::Arbitrum => arbitrum::V4_POOL_MANAGER,
            Self::Avalanche => avalanche::V4_POOL_MANAGER,
            Self::Base => base::V4_POOL_MANAGER,
            Self::Monad => monad::V4_POOL_MANAGER,
            Self::Bsc => bsc::V4_POOL_MANAGER,
            Self::Robinhood => robinhood::V4_POOL_MANAGER,
        }
    }
    pub fn v4_state_view(self) -> &'static str {
        match self {
            Self::Ethereum => uniswap_v4::STATE_VIEW,
            Self::Arbitrum => arbitrum::V4_STATE_VIEW,
            Self::Avalanche => avalanche::V4_STATE_VIEW,
            Self::Base => base::V4_STATE_VIEW,
            Self::Monad => monad::V4_STATE_VIEW,
            Self::Bsc => bsc::V4_STATE_VIEW,
            Self::Robinhood => robinhood::V4_STATE_VIEW,
        }
    }
    pub fn morpho_v1(self) -> Option<&'static str> {
        match self {
            Self::Ethereum => Some(morpho::VAULT_V1_FACTORY),
            Self::Arbitrum => Some(arbitrum::MORPHO_V1_FACTORY),
            Self::Base => Some(base::MORPHO_V1_FACTORY),
            Self::Monad => Some(monad::MORPHO_V1_FACTORY),
            Self::Bsc => Some(bsc::MORPHO_V1_FACTORY),
            Self::Robinhood | Self::Avalanche => None,
        }
    }
    pub fn morpho_legacy(self) -> Option<&'static str> {
        match self {
            Self::Ethereum => Some(morpho::VAULT_V1_LEGACY_FACTORY),
            Self::Base => Some(base::MORPHO_V1_LEGACY_FACTORY),
            Self::Monad | Self::Bsc | Self::Robinhood | Self::Arbitrum | Self::Avalanche => None,
        }
    }
    pub fn morpho_v2(self) -> Option<&'static str> {
        match self {
            Self::Avalanche | Self::Bsc => None,
            Self::Ethereum => Some(morpho::VAULT_V2_FACTORY),
            Self::Arbitrum => Some(arbitrum::MORPHO_V2_FACTORY),
            Self::Base => Some(base::MORPHO_V2_FACTORY),
            Self::Monad => Some(monad::MORPHO_V2_FACTORY),
            Self::Robinhood => Some(robinhood::MORPHO_V2_FACTORY),
        }
    }
}
