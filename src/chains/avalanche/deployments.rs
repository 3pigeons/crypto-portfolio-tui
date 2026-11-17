//! Avalanche C-Chain mainnet deployments, verified 2026-11-02.
//! <https://github.com/aave-dao/aave-address-book/blob/main/src/AaveV3Avalanche.sol>
//! <https://github.com/aave-dao/aave-address-book/blob/main/src/AaveV2Avalanche.sol>
//! <https://developers.uniswap.org/deployments.json>
use crate::chains::evm::protocols::aave;

pub const AAVE_MARKETS: &[aave::Market] = &[
    aave::Market {
        id: "v3-core",
        label: "V3 Avalanche",
        addresses_provider: "0xa97684ead0e402dc232d5a977953df7ecbab3cdb",
        pool: "0x794a61358d6845594f94dc1db02a252b5b4814ad",
        provider: "0x243aa95cac2a25651eda86e80bee66114413c43b",
    },
    aave::Market {
        id: "v2-core",
        label: "V2 Avalanche",
        addresses_provider: "0xb6a86025f0fe1862b372cb0ca18ce3ede02a318f",
        pool: "0x4f01aed16d97e3ab5ab2b501154dc9bb0f1a5a2c",
        provider: "0x65285e9dfab318f57051ab2b139cccf232945451",
    },
];

pub const V3_FACTORY: &str = "0x740b1c1de25031c31ff4fc9a62f554a55cdc1bad";
pub const V3_MANAGER: &str = "0x655c406ebfa14ee2006250925e54ec43ad184f8b";
pub const V4_POOL_MANAGER: &str = "0x06380c0e0912312b5150364b9dc4542ba0dbbc85";
pub const V4_MANAGER: &str = "0xb74b1f14d2754acfcbbe1a221023a5cf50ab8acd";
pub const V4_STATE_VIEW: &str = "0xc3c9e198c735a4b97e3e683f391ccbdd60b69286";
