//! Selected ABI shapes from Instadapp/fluid-contracts-public mainnet deployments.
//! Tuple order and widths match LendingResolver, VaultResolver, and DexResolver.
use alloy_sol_types::sol;
sol! {
    #[derive(Default)]
    struct VaultUserPosition {
        uint256 nftId;
        address owner;
        bool isLiquidated;
        bool isSupplyPosition;
        int256 tick;
        uint256 tickId;
        uint256 beforeSupply;
        uint256 beforeBorrow;
        uint256 beforeDustBorrow;
        uint256 supply;
        uint256 borrow;
        uint256 dustBorrow;
    }
    #[derive(Default)]
    struct VaultTokens {
        address token0;
        address token1;
    }
    #[derive(Default)]
    struct VaultConstantViews {
        address liquidity;
        address factory;
        address operateImplementation;
        address adminImplementation;
        address secondaryImplementation;
        address deployer;
        address supply;
        address borrow;
        VaultTokens supplyToken;
        VaultTokens borrowToken;
        uint256 vaultId;
        uint256 vaultType;
        bytes32 supplyExchangePriceSlot;
        bytes32 borrowExchangePriceSlot;
        bytes32 userSupplySlot;
        bytes32 userBorrowSlot;
    }
    #[derive(Default)]
    struct VaultConfigs {
        uint16 supplyRateMagnifier;
        uint16 borrowRateMagnifier;
        uint16 collateralFactor;
        uint16 liquidationThreshold;
        uint16 liquidationMaxLimit;
        uint16 withdrawalGap;
        uint16 liquidationPenalty;
        uint16 borrowFee;
        address oracle;
        uint256 oraclePriceOperate;
        uint256 oraclePriceLiquidate;
        address rebalancer;
        uint256 lastUpdateTimestamp;
    }
    #[derive(Default)]
    struct VaultExchangePricesAndRates {
        uint256 lastStoredLiquiditySupplyExchangePrice;
        uint256 lastStoredLiquidityBorrowExchangePrice;
        uint256 lastStoredVaultSupplyExchangePrice;
        uint256 lastStoredVaultBorrowExchangePrice;
        uint256 liquiditySupplyExchangePrice;
        uint256 liquidityBorrowExchangePrice;
        uint256 vaultSupplyExchangePrice;
        uint256 vaultBorrowExchangePrice;
        uint256 supplyRateLiquidity;
        uint256 borrowRateLiquidity;
        int256 supplyRateVault;
        int256 borrowRateVault;
        int256 rewardsOrFeeRateSupply;
        int256 rewardsOrFeeRateBorrow;
    }
    #[derive(Default)]
    struct VaultTotalSupplyAndBorrow {
        uint256 totalSupplyVault;
        uint256 totalBorrowVault;
        uint256 totalSupplyLiquidityOrDex;
        uint256 totalBorrowLiquidityOrDex;
        uint256 absorbedSupply;
        uint256 absorbedBorrow;
    }
    #[derive(Default)]
    struct VaultLimitsAndAvailability {
        uint256 withdrawLimit;
        uint256 withdrawableUntilLimit;
        uint256 withdrawable;
        uint256 borrowLimit;
        uint256 borrowableUntilLimit;
        uint256 borrowable;
        uint256 borrowLimitUtilization;
        uint256 minimumBorrowing;
    }
    #[derive(Default)]
    struct VaultCurrentBranchState {
        uint256 status;
        int256 minimaTick;
        uint256 debtFactor;
        uint256 partials;
        uint256 debtLiquidity;
        uint256 baseBranchId;
        int256 baseBranchMinima;
    }
    #[derive(Default)]
    struct VaultVaultState {
        uint256 totalPositions;
        int256 topTick;
        uint256 currentBranch;
        uint256 totalBranch;
        uint256 totalBorrow;
        uint256 totalSupply;
        VaultCurrentBranchState currentBranchState;
    }
    #[derive(Default)]
    struct VaultUserSupplyData {
        bool modeWithInterest;
        uint256 supply;
        uint256 withdrawalLimit;
        uint256 lastUpdateTimestamp;
        uint256 expandPercent;
        uint256 expandDuration;
        uint256 baseWithdrawalLimit;
        uint256 withdrawableUntilLimit;
        uint256 withdrawable;
        uint256 decayEndTimestamp;
        uint256 decayAmount;
    }
    #[derive(Default)]
    struct VaultUserBorrowData {
        bool modeWithInterest;
        uint256 borrow;
        uint256 borrowLimit;
        uint256 lastUpdateTimestamp;
        uint256 expandPercent;
        uint256 expandDuration;
        uint256 baseBorrowLimit;
        uint256 maxBorrowLimit;
        uint256 borrowableUntilLimit;
        uint256 borrowable;
        uint256 borrowLimitUtilization;
    }
    #[derive(Default)]
    struct VaultVaultEntireData {
        address vault;
        bool isSmartCol;
        bool isSmartDebt;
        VaultConstantViews constantVariables;
        VaultConfigs configs;
        VaultExchangePricesAndRates exchangePricesAndRates;
        VaultTotalSupplyAndBorrow totalSupplyAndBorrow;
        VaultLimitsAndAvailability limitsAndAvailability;
        VaultVaultState vaultState;
        VaultUserSupplyData liquidityUserSupplyData;
        VaultUserBorrowData liquidityUserBorrowData;
    }
    #[derive(Default)]
    struct DexShiftData {
        uint256 oldUpper;
        uint256 oldLower;
        uint256 duration;
        uint256 startTimestamp;
        uint256 oldTime;
    }
    #[derive(Default)]
    struct DexCenterPriceShift {
        uint256 shiftPercentage;
        uint256 duration;
        uint256 startTimestamp;
    }
    #[derive(Default)]
    struct DexShiftChanges {
        bool isRangeChangeActive;
        bool isThresholdChangeActive;
        bool isCenterPriceShiftActive;
        DexShiftData rangeShift;
        DexShiftData thresholdShift;
        DexCenterPriceShift centerPriceShift;
    }
    #[derive(Default)]
    struct DexDexState {
        uint256 lastToLastStoredPrice;
        uint256 lastStoredPrice;
        uint256 centerPrice;
        uint256 lastUpdateTimestamp;
        uint256 lastPricesTimeDiff;
        uint256 oracleCheckPoint;
        uint256 oracleMapping;
        uint256 totalSupplyShares;
        uint256 totalBorrowShares;
        bool isSwapAndArbitragePaused;
        DexShiftChanges shifts;
        uint256 token0PerSupplyShare;
        uint256 token1PerSupplyShare;
        uint256 token0PerBorrowShare;
        uint256 token1PerBorrowShare;
    }
    interface LendingResolver {
        function getAllFTokens() external returns (address[] result0);
    }
    interface VaultResolver {
        function FACTORY() external returns (address result0);
        function positionsByUser(address user_) external returns (VaultUserPosition[] userPositions_, VaultVaultEntireData[] vaultsData_);
    }
    interface DexResolver {
        function getAllDexAddresses() external returns (address[] dexes_);
        function getDexState(address dex_) external returns (DexDexState state_);
        function getUserBorrowDataRaw(address dex_, address user_) external returns (uint256 result0);
        function getUserSupplyDataRaw(address dex_, address user_) external returns (uint256 result0);
    }
}
