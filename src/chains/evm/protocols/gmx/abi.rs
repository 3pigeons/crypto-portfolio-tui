//! Read-only GMX v2 ABIs from gmx-io/gmx-synthetics (2026-11-02).
use alloy_sol_types::sol;

sol! {
    #[derive(Debug, PartialEq, Eq)]
    struct Market {
        address marketToken;
        address indexToken;
        address longToken;
        address shortToken;
    }
    #[derive(Debug, PartialEq, Eq)]
    struct Glv {
        address glvToken;
        address longToken;
        address shortToken;
    }
    struct GlvInfo { Glv glv; address[] markets; }
    struct TokenPrice { uint256 min; uint256 max; }
    #[derive(Default)]
    struct PoolValueInfo {
        int256 poolValue;
        int256 longPnl;
        int256 shortPnl;
        int256 netPnl;
        uint256 longTokenAmount;
        uint256 shortTokenAmount;
        uint256 longTokenUsd;
        uint256 shortTokenUsd;
        uint256 totalBorrowingFees;
        uint256 borrowingFeePoolFactor;
        uint256 impactPoolAmount;
        uint256 lentImpactPoolAmount;
    }
    interface DataStore {
        function getAddressCount(bytes32 key) external view returns (uint256);
    }
    interface Reader {
        function getMarkets(address dataStore, uint256 start, uint256 end) external view returns (Market[]);
        function getMarket(address dataStore, address key) external view returns (Market);
        function getMarketTokenPrice(
            address dataStore, Market market, TokenPrice indexTokenPrice,
            TokenPrice longTokenPrice, TokenPrice shortTokenPrice,
            bytes32 pnlFactorType, bool maximize
        ) external view returns (int256 price, PoolValueInfo poolValueInfo);
    }
    interface GlvReader {
        function getGlvs(address dataStore, uint256 start, uint256 end) external view returns (Glv[]);
        function getGlvInfo(address dataStore, address glv) external view returns (GlvInfo);
        function getGlvTokenPrice(
            address dataStore, address[] marketAddresses, TokenPrice[] indexTokenPrices,
            TokenPrice longTokenPrice, TokenPrice shortTokenPrice,
            address glv, bool maximize
        ) external view returns (uint256 price, uint256 value, uint256 supply);
    }
}
