//! Typed, read-only calls shared by EVM wallets and protocol readers.
use alloy_primitives::U256;
use alloy_sol_types::sol;
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;

pub const ARBSYS: &str = "0x0000000000000000000000000000000000000064";
pub const MULTICALL: &str = "0xca11bde05977b3631167028862be2a173976ca11";
/// Internal identity for a network's native currency, not an ERC-20 contract.
pub const NATIVE_CURRENCY: &str = "0xeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
/// Backward-compatible Ethereum name for the native-currency identity.
pub const NATIVE_ETH: &str = NATIVE_CURRENCY;

sol! {
    struct Call3 { address target; bool allowFailure; bytes callData; }
    struct CallResult { bool success; bytes returnData; }
    interface Multicall3 {
        function aggregate3(Call3[] calldata calls) external payable returns (CallResult[] memory results);
        function getEthBalance(address wallet) external view returns (uint256 value);
        function getBlockNumber() external view returns (uint256 value);
        function getChainId() external view returns (uint256 value);
    }
    interface ArbSys {
        function arbBlockNumber() external view returns (uint256 value);
    }
    interface ERC20 {
        function balanceOf(address wallet) external view returns (uint256 value);
        function decimals() external view returns (uint8 value);
        function symbol() external view returns (string value);
    }
}

/// Format the integer before parsing so a raw uint256 does not first have to
/// fit Decimal's 96-bit mantissa. Never round unsupported quantities silently.
pub fn amount(raw: U256, decimals: u8) -> Result<Decimal> {
    ensure!(decimals <= 28, "Unsupported EVM token precision {decimals}");
    let mut digits = raw.to_string();
    if decimals > 0 {
        let scale = decimals as usize;
        if digits.len() <= scale {
            digits = format!("{:0>width$}", digits, width = scale + 1);
        }
        digits.insert(digits.len() - scale, '.');
        while digits.ends_with('0') {
            digits.pop();
        }
        if digits.ends_with('.') {
            digits.pop();
        }
    }
    Decimal::from_str_exact(&digits).context("EVM balance exceeds exact decimal precision")
}
