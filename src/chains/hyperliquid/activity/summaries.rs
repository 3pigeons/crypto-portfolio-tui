//! Describe submitted actions and posted ledger amounts, never inferred fills.
use crate::activity::display_text;
use serde_json::Value;
pub(super) fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(display_text(value, 80)),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}
fn amount(value: &Value) -> String {
    let amount = value
        .get("amount")
        .or_else(|| value.get("usdc"))
        .and_then(scalar)
        .unwrap_or_default();
    let token = value["token"]
        .as_str()
        .map(|token| token.rsplit_once(":0x").map_or(token, |(name, _)| name))
        .or_else(|| (value.get("usdc").is_some() || value["type"] == "usdSend").then_some("USDC"))
        .unwrap_or("");
    format!("{amount} {}", display_text(token, 24))
        .trim()
        .to_owned()
}
fn transfer(wallet: &str, sender: &str, value: &Value) -> String {
    let destination = value["destination"].as_str().unwrap_or("");
    let received = destination.eq_ignore_ascii_case(wallet);
    let sent = sender.eq_ignore_ascii_case(wallet);
    let verb = match (sent, received) {
        (true, true) => "Self transfer",
        (_, true) => "Received",
        (true, _) => "Sent",
        _ => "Transfer",
    };
    format!("{verb} {}", amount(value)).trim().to_owned()
}
fn orders(verb: &str, action: &Value, key: &str) -> String {
    match action[key].as_array() {
        Some(items) => format!(
            "{verb} {} {}",
            items.len(),
            if items.len() == 1 { "order" } else { "orders" }
        ),
        None => format!("{verb} orders"),
    }
}
pub(super) fn action(wallet: &str, sender: &str, action: &Value) -> String {
    match action["type"].as_str().unwrap_or("") {
        "order" => orders("Place", action, "orders"),
        "cancel" | "cancelByCloid" => orders("Cancel", action, "cancels"),
        "modify" | "batchModify" => "Modify orders".into(),
        "twapOrder" => "Place TWAP order".into(),
        "twapCancel" => "Cancel TWAP order".into(),
        "usdSend" | "spotSend" | "sendAsset" => transfer(wallet, sender, action),
        "usdClassTransfer" => match action["toPerp"].as_bool() {
            Some(true) => "Move USDC to perps",
            Some(false) => "Move USDC to spot",
            None => "Move USDC between spot/perps",
        }
        .into(),
        "withdraw3" => format!(
            "Withdraw {} USDC",
            action.get("amount").and_then(scalar).unwrap_or_default()
        )
        .trim()
        .into(),
        "sendToEvmWithData" => "Bridge to HyperEVM".into(),
        "cDeposit" => "Move HYPE into staking".into(),
        "cWithdraw" => "Request staking withdrawal".into(),
        "tokenDelegate" => match action["isUndelegate"].as_bool() {
            Some(true) => "Undelegate HYPE",
            Some(false) => "Delegate HYPE",
            None => "Update HYPE delegation",
        }
        .into(),
        "vaultTransfer" => match action["isDeposit"].as_bool() {
            Some(true) => "Deposit into vault",
            Some(false) => "Withdraw from vault",
            None => "Vault transfer",
        }
        .into(),
        "approveAgent" => "Approve API agent".into(),
        "approveBuilderFee" => "Approve builder fee".into(),
        "updateLeverage" => "Update leverage".into(),
        "updateIsolatedMargin" => "Update isolated margin".into(),
        "linkStakingUser" => "Link staking account".into(),
        kind => format!("Core action: {}", display_text(kind, 64)),
    }
}
pub(super) fn ledger(wallet: &str, delta: &Value) -> String {
    match delta["type"].as_str().unwrap_or("") {
        "deposit" => format!("Deposit {}", amount(delta)),
        "withdraw" => format!("Withdrawal {}", amount(delta)),
        "send" | "spotTransfer" | "internalTransfer" | "subAccountTransfer" => {
            transfer(wallet, delta["user"].as_str().unwrap_or(""), delta)
        }
        "accountClassTransfer" => "Move funds between spot/perps".into(),
        "cStakingTransfer" => format!("Staking transfer {}", amount(delta)),
        "spotGenesis" => format!("Token distribution {}", amount(delta)),
        "vaultDeposit" => "Vault deposit".into(),
        "vaultWithdraw" => "Vault withdrawal".into(),
        "vaultLeaderCommission" => "Vault leader commission".into(),
        "rewardsClaim" => "Claim rewards".into(),
        "liquidation" => "Liquidation".into(),
        kind => format!("Core ledger: {}", display_text(kind, 64)),
    }
}
