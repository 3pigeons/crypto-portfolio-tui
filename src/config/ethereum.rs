//! Ethereum configuration names backed by the shared EVM settings.
mod activity;
pub use super::evm::{
    EvmConfig as EthereumConfig, EvmPriceConfig as EthereumPriceConfig,
    EvmProtocolConfig as EthereumProtocolConfig, EvmTokenConfig as EthereumTokenConfig,
    valid_ethereum_address,
};
pub use activity::BlockscoutConfig;
