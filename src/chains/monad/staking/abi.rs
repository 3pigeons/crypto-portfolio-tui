//! Read-only ABI from <https://docs.monad.xyz/reference/staking/api>.
//! These getters require CALL, which Multicall3 aggregate3 supplies.
use alloy_sol_types::sol;

sol! {
    interface Staking {
        function getEpoch() external returns (uint64 epoch, bool inEpochDelayPeriod);
        function getDelegations(address delegator, uint64 startValId) external
            returns (bool isDone, uint64 nextValId, uint64[] valIds);
        function getDelegator(uint64 validatorId, address delegator) external returns (
            uint256 stake, uint256 accRewardPerToken, uint256 unclaimedRewards,
            uint256 deltaStake, uint256 nextDeltaStake, uint64 deltaEpoch, uint64 nextDeltaEpoch
        );
    }
}
