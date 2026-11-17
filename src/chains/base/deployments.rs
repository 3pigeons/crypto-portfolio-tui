//! Base identities from protocol-owned deployment registries, checked
//! 2026-10-29. Live canonical factory/provider checks still run at each snapshot.
use crate::chains::evm::protocols::{aave, compound};

pub const AAVE_MARKETS: &[aave::Market] = &[aave::Market {
    id: "v3-core",
    label: "V3 Base",
    provider: "0x0f43731eb8d45a581f4a36dd74f5f358bc90c73a",
    addresses_provider: "0xe20fcbdbffc4dd138ce8b2e6fbb6cb49777ad64d",
    pool: "0xa238dd80c259a72e81d7e4664a9801593f98d1c5",
}];

pub const COMPOUND_MARKETS: &[compound::Market] = &[
    compound::Market {
        id: "usdc",
        label: "USDC",
        comet: "0xb125e6687d4313864e53df431d5425969c15eb2f",
        base: "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
    },
    compound::Market {
        id: "weth",
        label: "WETH",
        comet: "0x46e6b214b524310239732d51387075e0e70970bf",
        base: "0x4200000000000000000000000000000000000006",
    },
    compound::Market {
        id: "usdbc",
        label: "USDbC",
        comet: "0x9c4ec768c28520b50860ea7a15bd7213a9ff58bf",
        base: "0xd9aaec86b65d86f6a7b5b1b0c42ffa531710b6ca",
    },
    compound::Market {
        id: "usds",
        label: "USDS",
        comet: "0x2c776041ccfe903071af44aa147368a9c8eea518",
        base: "0x820c137fa70c8691f0e44dc420a5e53c168921dc",
    },
];

pub const V3_MANAGER: &str = "0x03a520b32c04bf3beef7beb72e919cf822ed34f1";
pub const V3_FACTORY: &str = "0x33128a8fc17869897dce68ed026d694621f6fdfd";
pub const V4_MANAGER: &str = "0x7c5f5a4bbd8fd63184577525326123b519429bdc";
pub const V4_POOL_MANAGER: &str = "0x498581ff718922c3f8e6a244956af099b2652b2b";
pub const V4_STATE_VIEW: &str = "0xa3c0c9b65bad0b08107aa264b0f3db444b867a71";
pub const MORPHO_V1_FACTORY: &str = "0xff62a7c278c62ed665133147129245053bbf5918";
pub const MORPHO_V1_LEGACY_FACTORY: &str = "0xa9c3d3a366466fa809d1ae982fb2c46e5fc41101";
pub const MORPHO_CORE: &str = "0xbbbbbbbbbb9cc5e90e3b3af64bdaf62c37eeffcb";
pub const MORPHO_V2_FACTORY: &str = "0x4501125508079a99ebbebce205dec9593c2b5857";
