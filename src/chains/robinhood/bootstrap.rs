//! Normalize the issuer's once-per-session identity registry. Corporate-action
//! multipliers and API balances are not inputs to address-scoped token quotes.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(crate) fn token_list(value: &Value) -> Result<Value> {
    let assets = value["assets"]
        .as_array()
        .context("Missing Robinhood asset registry")?;
    ensure!(
        assets.len() <= 50_000,
        "Robinhood asset registry is oversized"
    );
    let mut tokens = Vec::new();
    for asset in assets {
        let deployments = asset["deployments"]
            .as_array()
            .context("Missing Robinhood asset deployments")?;
        ensure!(
            deployments.len() <= 128,
            "Robinhood asset has too many deployments"
        );
        for deployment in deployments {
            let chain = deployment["chainId"]
                .as_u64()
                .context("Invalid Robinhood deployment chain")?;
            if chain != 4663 {
                continue;
            }
            let address = deployment["contractAddress"]
                .as_str()
                .context("Missing Robinhood token address")?;
            let symbol = asset["tokenSymbol"]
                .as_str()
                .context("Missing Robinhood token symbol")?;
            tokens.push(json!({"chainId":chain,"address":address,"symbol":symbol}));
        }
    }
    Ok(json!({"tokens":tokens}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issuer_registry_keeps_mainnet_identities_and_ignores_quotes_and_multipliers() {
        let value = json!({"assets":[{"tokenSymbol":"AAPL","currentMultiplier":"1.5",
            "bid":"999999999", "deployments":[
                {"chainId":4663,"contractAddress":"mainnet"},
                {"chainId":46630,"contractAddress":"testnet"},
                {"chainId":1,"contractAddress":"ethereum"}]}]});
        assert_eq!(
            token_list(&value).unwrap(),
            json!({"tokens":[
                {"chainId":4663,"address":"mainnet","symbol":"AAPL"}
            ]})
        );
    }

    #[test]
    fn issuer_registry_rejects_incomplete_identity_records() {
        for value in [
            json!({}),
            json!({"assets":[{}]}),
            json!({"assets":[{"tokenSymbol":"AAPL","deployments":[{"chainId":"4663"}]}]}),
            json!({"assets":[{"tokenSymbol":"AAPL","deployments":[{"chainId":4663}]}]}),
        ] {
            assert!(token_list(&value).is_err());
        }
    }
}
