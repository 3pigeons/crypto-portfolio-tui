//! BNB Smart Chain mainnet identities from protocol-owned deployment registries,
//! verified 2026-10-30. Runtime provider/factory/custody guards still apply.
use crate::chains::evm::protocols::aave;

pub const AAVE_MARKETS: &[aave::Market] = &[aave::Market {
    id: "v3-core",
    label: "V3 BNB",
    provider: "0xc90df74a7c16245c5f5c5870327ceb38fe5d5328",
    addresses_provider: "0xff75b6da14ffbbfd355daf7a2731456b3562ba6d",
    pool: "0x6807dc923806fe8fd134338eabca509979a7e0cb",
}];
pub const V3_MANAGER: &str = "0x7b8a01b39d58278b5de7e48c8449c9f4f5170613";
pub const V3_FACTORY: &str = "0xdb1d10011ad0ff90774d0c6bb92e5c5c8b4461f7";
pub const V4_MANAGER: &str = "0x7a4a5c919ae2541aed11041a1aeee68f1287f95b";
pub const V4_POOL_MANAGER: &str = "0x28e2ea090877bf75740558f6bfb36a5ffee9e9df";
pub const V4_STATE_VIEW: &str = "0xd13dd3d6e93f276fafc9db9e6bb47c1180aee0c4";
pub const MORPHO_CORE: &str = "0x01b0bd309aa75547f7a37ad7b1219a898e67a83a";
pub const MORPHO_V1_FACTORY: &str = "0x92983687e672ca6d96530f9dbe11a196ce905d72";
pub const PANCAKE_V3_MANAGER: &str = "0x46a15b0b27311cedf172ab29e4f4766fbe7f4364";
pub const PANCAKE_V3_FACTORY: &str = "0x0bfbcf9fa4f9c56b0f40a671ad40e0805a091865";
pub const PANCAKE_MASTER_CHEF: &str = "0x556b9306565093c855aea9ae92a594704c2cd59e";
pub const VENUS_CORE: &str = "0xfd36e2c2a6789db23113685031d7f16329158384";
pub const VENUS_POOL_REGISTRY: &str = "0x9f7b01a536afa00ef10310a162877fd792cd0666";
pub const VENUS_VBNB: &str = "0xa07c5b74c9b40447a954e1466938b865b6bbea36";
pub const VENUS_VAI_CONTROLLER: &str = "0x004065d34c6b18ce4370ced1cebde94865dbfafe";
pub const VAI: &str = "0x4bd17003473389a42daf6a0a729f6fdb328bbbd7";
