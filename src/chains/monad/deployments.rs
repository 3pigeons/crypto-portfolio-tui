//! Monad mainnet identities from protocol-owned deployment registries, checked
//! 2026-10-29. Canonical provider/factory/manager guards still run at each snapshot.
use crate::chains::evm::protocols::aave;

// Monad native staking API: https://docs.monad.xyz/reference/staking/api
pub const STAKING: &str = "0x0000000000000000000000000000000000001000";

pub const AAVE_MARKETS: &[aave::Market] = &[aave::Market {
    id: "v3-core",
    label: "V3 Monad",
    provider: "0xb65a68b98274ef7d9a60e0c0747dd1bec3d32fad",
    addresses_provider: "0x34793fb9935f7bb5e5ae920fb963f39063e7a615",
    pool: "0x69a5f9ad4f96ebf0a0c792dd42a01cc5c0102fef",
}];
pub const V3_MANAGER: &str = "0x7197e214c0b767cfb76fb734ab638e2c192f4e53";
pub const V3_FACTORY: &str = "0x204faca1764b154221e35c0d20abb3c525710498";
pub const V4_MANAGER: &str = "0x5b7ec4a94ff9bedb700fb82ab09d5846972f4016";
pub const V4_POOL_MANAGER: &str = "0x188d586ddcf52439676ca21a244753fa19f9ea8e";
pub const V4_STATE_VIEW: &str = "0x77395f3b2e73ae90843717371294fa97cc419d64";
pub const MORPHO_CORE: &str = "0xd5d960e8c380b724a48ac59e2dff1b2cb4a1eaee";
pub const MORPHO_V1_FACTORY: &str = "0x33f20973275b2f574488b18929cd7dcbf1abf275";
pub const MORPHO_V2_FACTORY: &str = "0x8b2f922162fbb60a6a072cc784a2e4168fb0bb0c";

// Neverland's main market and three isolated markets, from its mainnet registry.
pub const NEVERLAND_MARKETS: &[aave::Market] = &[
    aave::Market {
        id: "neverland-main",
        label: "Main",
        provider: "0xfd0b6b6f736376f7b99ee989c749007c7757fdba",
        addresses_provider: "0x49d75170f55c964dfdd6726c74fdedee75553a0f",
        pool: "0x80f00661b13cc5f6ccd3885be7b4c9c67545d585",
    },
    aave::Market {
        id: "neverland-pendle-ausd",
        label: "Isolated Pendle AUSD",
        provider: "0xeeb78818c026a3c1b82804627d101e27ce5e60cb",
        addresses_provider: "0xb80397a931fcfda3ac999a3a5639c328dc72a58f",
        pool: "0x690ad251a0d9c8a47cf1bc5e4c0dbd3131ee09d3",
    },
    aave::Market {
        id: "neverland-pendle-shmon",
        label: "Isolated Pendle shMON",
        provider: "0xd2638fb3b0b5cb81a6cdc856cb72f95cb4103c43",
        addresses_provider: "0x300fa05f6fc9503eabaacb1dec7c35d65229f86f",
        pool: "0x99cbb76041fb8206e2459085afb98bbc683db527",
    },
    aave::Market {
        id: "neverland-yuzu",
        label: "Isolated Yuzu",
        provider: "0x5db4ae52ec0ac110c10e11580e6a85d66179ccb4",
        addresses_provider: "0xd5b80eca4a3f67c2f8919927907e5f0b64f1f5d3",
        pool: "0xf1a9323d97572a6d673e193d7fe0ecc8b7dcd4b8",
    },
];
pub const NEVERLAND_WRAPPER_FACTORY: &str = "0x81148e8e1d9910080317e11c9f178559ba23bc80";
pub const CURVANCE_REGISTRY: &str = "0x1310f352f1389969ece6741671c4b919523912ff";
pub const CURVANCE_AUSD_OPTIMIZER: &str = "0xad663ac84052b52be4ed1b27ba416505e84a00bf";
