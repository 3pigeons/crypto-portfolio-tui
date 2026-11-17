//! Chain adapters. Each owns its discovery, pricing and state semantics;
//! the shared tracker schedules and publishes their normalized snapshots.
pub mod arbitrum;
pub mod avalanche;
pub mod base;
pub mod bitcoin;
pub mod bsc;
pub mod ethereum;
pub mod evm;
pub mod hyperliquid;
pub mod lighter;
pub mod monad;
mod reference_prices;
pub mod robinhood;
pub mod solana;
pub mod thru;
