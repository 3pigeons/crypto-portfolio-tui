//! Arbitrum One deployments from protocol-owned registries, checked 2026-11-02.
//! Aave: <https://github.com/aave-dao/aave-address-book/blob/main/src/AaveV3Arbitrum.sol>
//! Compound: <https://github.com/compound-finance/comet/tree/main/deployments/arbitrum>
//! Morpho: <https://github.com/morpho-org/sdks/blob/main/packages/morpho-ts/src/addresses.ts>
//! Uniswap: <https://developers.uniswap.org/deployments.json>
use crate::chains::evm::protocols::{aave, compound};

pub const AAVE_MARKETS: &[aave::Market] = &[aave::Market {
    id: "v3-core",
    label: "V3 Arbitrum",
    addresses_provider: "0xa97684ead0e402dc232d5a977953df7ecbab3cdb",
    pool: "0x794a61358d6845594f94dc1db02a252b5b4814ad",
    provider: "0x243aa95cac2a25651eda86e80bee66114413c43b",
}];

pub const COMPOUND_MARKETS: &[compound::Market] = &[
    compound::Market {
        id: "usdc",
        label: "USDC",
        comet: "0x9c4ec768c28520b50860ea7a15bd7213a9ff58bf",
        base: "0xaf88d065e77c8cc2239327c5edb3a432268e5831",
    },
    compound::Market {
        id: "usdc.e",
        label: "USDC.e",
        comet: "0xa5edbdd9646f8dff606d7448e414884c7d905dca",
        base: "0xff970a61a04b1ca14834a43f5de4533ebddb5cc8",
    },
    compound::Market {
        id: "usdt",
        label: "USDT",
        comet: "0xd98be00b5d27fc98112bde293e487f8d4ca57d07",
        base: "0xfd086bc7cd5c481dcc9c85ebe478a1c0b69fcbb9",
    },
    compound::Market {
        id: "weth",
        label: "WETH",
        comet: "0x6f7d514bbd4aff3bcd1140b7344b32f063dee486",
        base: "0x82af49447d8a07e3bd95bd0d56f35241523fbab1",
    },
];

pub const V3_FACTORY: &str = "0x1f98431c8ad98523631ae4a59f267346ea31f984";
pub const V3_MANAGER: &str = "0xc36442b4a4522e871399cd717abdd847ab11fe88";
pub const V4_POOL_MANAGER: &str = "0x360e68faccca8ca495c1b759fd9eee466db9fb32";
pub const V4_MANAGER: &str = "0xd88f38f930b7952f2db2432cb002e7abbf3dd869";
pub const V4_STATE_VIEW: &str = "0x76fd297e2d437cd7f76d50f01afe6160f86e9990";
pub const MORPHO_CORE: &str = "0x6c247b1f6182318877311737bac0844baa518f5e";
pub const MORPHO_V1_FACTORY: &str = "0x878988f5f561081deea117717052164ea1ef0c82";
pub const MORPHO_V2_FACTORY: &str = "0x6b46fa3cc9ebf8ab230abac664e37f2966bf7971";
