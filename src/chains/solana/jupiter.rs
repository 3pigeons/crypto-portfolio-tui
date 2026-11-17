//! Jupiter verification is a session snapshot, loaded once on first startup read.
//! Prices are independent: only accepted, held mints are requested on each refresh.
use crate::{
    chains::solana::SOL_MINT,
    config::{JupiterConfig, TokenFilter, valid_address},
    http::Http,
    model::{TokenTrust, decimal},
    scheduling::Endpoint,
};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use reqwest::{RequestBuilder, header::HeaderValue};
use rust_decimal::Decimal;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::sync::OnceCell;

pub const JUPITER_API: &str = "https://api.jup.ag";

#[derive(Debug)]
pub struct Token {
    pub symbol: String,
    pub suspicious: bool,
}

#[derive(Debug)]
pub struct Registry {
    pub tokens: BTreeMap<String, Token>,
    pub loaded_at: Timestamp,
}

impl Registry {
    pub fn parse(data: &Value) -> Result<Self> {
        let mut tokens = BTreeMap::new();
        for row in data
            .as_array()
            .context("Invalid Jupiter registry: expected array")?
        {
            let mint = row["id"]
                .as_str()
                .context("Jupiter registry entry missing mint")?;
            ensure!(valid_address(mint), "Invalid Jupiter registry mint");
            if row["isVerified"].as_bool() != Some(true) {
                continue;
            }
            let symbol = row["symbol"]
                .as_str()
                .unwrap_or("Token")
                .chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect();
            let suspicious = row["audit"].get("isSus").is_some();
            ensure!(
                tokens
                    .insert(mint.into(), Token { symbol, suspicious })
                    .is_none(),
                "Duplicate mint in Jupiter registry"
            );
        }
        ensure!(!tokens.is_empty(), "Jupiter verified registry is empty");
        Ok(Self {
            tokens,
            loaded_at: Timestamp::now(),
        })
    }
}

pub fn trust(mint: &str, registry: Option<&Registry>, filter: &TokenFilter) -> TokenTrust {
    if mint == SOL_MINT {
        return TokenTrust::Native;
    }
    if filter.allow.iter().any(|m| m == mint) {
        return TokenTrust::UserAllowed;
    }
    match registry.and_then(|r| r.tokens.get(mint)) {
        Some(token) if token.suspicious => TokenTrust::Suspicious,
        Some(_) => TokenTrust::Verified,
        None => TokenTrust::Unverified,
    }
}

#[derive(Clone, Debug)]
pub struct Price {
    pub usd: Decimal,
    pub block_id: u64,
    /// None is a direct Jupiter quote; derived quotes identify state and base quote.
    pub provenance: Option<String>,
}

impl Price {
    pub fn fresh(&self, current_slot: u64, max_age_slots: u64) -> bool {
        self.usd > Decimal::ZERO
            && self.block_id <= current_slot.saturating_add(32)
            && current_slot.saturating_sub(self.block_id) <= max_age_slots
    }
}

pub type Prices = BTreeMap<String, Price>;

pub fn parse_prices(data: &Value, requested: &BTreeSet<String>) -> Result<Prices> {
    let mut prices = BTreeMap::new();
    for (mint, row) in data
        .as_object()
        .context("Invalid Jupiter prices: expected object")?
    {
        // Do not accept unsolicited mints from a provider response.
        if !requested.contains(mint) {
            continue;
        }
        let usd = decimal(&row["usdPrice"])?;
        let block_id = row["blockId"]
            .as_u64()
            .context("Missing Jupiter price blockId")?;
        prices.insert(
            mint.clone(),
            Price {
                usd,
                block_id,
                provenance: None,
            },
        );
    }
    Ok(prices)
}

#[derive(Clone)]
pub struct Jupiter {
    pub api_url: String,
    http: Http,
    api_key: Option<HeaderValue>,
    registry: Arc<OnceCell<std::result::Result<Arc<Registry>, String>>>,
    requests: Endpoint,
}

impl Jupiter {
    pub fn new(config: &JupiterConfig) -> Result<Self> {
        let api_key = match std::env::var(&config.api_key_env) {
            Ok(key) => {
                ensure!(
                    !key.trim().is_empty(),
                    "Jupiter API key environment variable is empty"
                );
                let mut header =
                    HeaderValue::from_str(&key).context("Invalid Jupiter API key header")?;
                header.set_sensitive(true);
                Some(header)
            }
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => anyhow::bail!("Jupiter API key environment variable is not valid Unicode"),
        };
        Ok(Self {
            api_url: JUPITER_API.into(),
            http: Http::new()?,
            requests: Endpoint::new(4),
            api_key,
            registry: Arc::new(OnceCell::new()),
        })
    }

    async fn json(&self, mut request: RequestBuilder) -> Result<Value> {
        if let Some(key) = &self.api_key {
            request = request.header("x-api-key", key.clone());
        }
        let policy = self.requests.request("jupiter", None);
        self.http.json_with_policy(request, Some(&policy)).await
    }

    pub async fn registry(&self) -> &std::result::Result<Arc<Registry>, String> {
        self.bootstrap_registry().await
    }

    pub async fn bootstrap_registry(&self) -> &std::result::Result<Arc<Registry>, String> {
        // Cache failures as well: no automatic registry refreshes, including r.
        self.registry
            .get_or_init(|| async {
                async {
                    let data = self
                        .json(
                            self.http
                                .client
                                .get(format!("{}/tokens/v2/tag", self.api_url))
                                .query(&[("query", "verified")]),
                        )
                        .await?;
                    Registry::parse(&data).map(Arc::new)
                }
                .await
                .map_err(|e| format!("Jupiter registry unavailable: {e:#}; restart to retry"))
            })
            .await
    }

    pub async fn prices(&self, mints: &BTreeSet<String>) -> Result<Prices> {
        let mints_vec: Vec<_> = mints.iter().collect();
        let mut prices = Prices::new();
        for chunk in mints_vec.chunks(50) {
            let ids = chunk
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(",");
            let data = self
                .json(
                    self.http
                        .client
                        .get(format!("{}/price/v3", self.api_url))
                        .query(&[("ids", ids)]),
                )
                .await
                .context("Jupiter prices")?;
            prices.extend(parse_prices(
                &data,
                &chunk.iter().map(|s| (*s).clone()).collect(),
            )?);
        }
        Ok(prices)
    }
}
