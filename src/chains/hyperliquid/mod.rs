//! HyperCore portfolios through the public read-only Info API. The EVM RPC is
//! used only to read the Core block-number precompile for refresh cadence.
mod activity;
mod bootstrap;
mod markets;
mod refresh;

use crate::{
    config::{HyperliquidConfig, TokenFilter},
    http::Http,
    scheduling::Endpoint,
    tracker::{ChainAdapter, SourceResult},
};
use alloy_primitives::U256;
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use bootstrap::Dex;
use serde_json::{Value, json};
use std::{str::FromStr, sync::Arc};
use tokio::sync::OnceCell;

const CORE_BLOCK_NUMBER: &str = "0x0000000000000000000000000000000000000809";
pub const HYPE: &str = "0x0d01dc56dcaaca66ad901c959b4011ec";
pub const USDC: &str = "0x6d1e7cde53ba9467b783cb7c530ce054";

#[derive(Clone)]
pub struct Hyperliquid {
    pub config: HyperliquidConfig,
    filter: TokenFilter,
    http: Http,
    requests: Endpoint,
    mainnet: Arc<OnceCell<()>>,
    dexes: Arc<OnceCell<Vec<Dex>>>,
}

impl Hyperliquid {
    pub fn new(mut config: HyperliquidConfig, mut filter: TokenFilter) -> Result<Self> {
        config.validate()?;
        for wallet in &mut config.wallets {
            wallet.address.make_ascii_lowercase();
        }
        for token in filter
            .ignore
            .iter_mut()
            .chain(&mut filter.include)
            .chain(&mut filter.allow)
        {
            if crate::config::valid_hyperliquid_token(token) {
                token.make_ascii_lowercase();
            }
        }
        Ok(Self {
            requests: Endpoint::new(config.max_in_flight),
            config,
            filter,
            http: Http::new()?,
            mainnet: Arc::new(OnceCell::new()),
            dexes: Arc::new(OnceCell::new()),
        })
    }

    async fn info(&self, body: Value) -> Result<Value> {
        let _permit = self.requests.acquire().await;
        let kind = body["type"].as_str().context("Missing Info request type")?;
        let request = self.http.json(
            self.http
                .client
                .post(format!(
                    "{}/info",
                    self.config.api_url.trim_end_matches('/')
                ))
                .json(&body),
        );
        let value = if matches!(
            kind,
            "userRole" | "userAbstraction" | "perpDexs" | "allPerpMetas"
        ) {
            crate::scheduling::collection::ResponseTimes::identity(request).await
        } else {
            request.await
        }
        .with_context(|| format!("HyperCore {kind}"))?;
        ensure!(
            !value.is_null() && value.get("error").is_none(),
            "HyperCore {kind} returned an error"
        );
        Ok(value)
    }

    /// Declare one related set of Info reads; the shared transport owns
    /// admission, concurrency, cancellation and provider feedback.
    async fn info_group(&self, bodies: Vec<Value>) -> Result<Vec<crate::http::Received>> {
        let requests = bodies
            .iter()
            .map(|body| {
                self.http
                    .client
                    .post(format!(
                        "{}/info",
                        self.config.api_url.trim_end_matches('/')
                    ))
                    .json(body)
            })
            .collect();
        let values = self
            .http
            .json_read_group(requests, &self.requests.request("info", None))
            .await?;
        for (body, received) in bodies.iter().zip(&values) {
            let value = &received.value;
            let kind = body["type"].as_str().context("Missing Info request type")?;
            ensure!(
                !value.is_null() && value.get("error").is_none(),
                "HyperCore {kind} returned an error"
            );
        }
        Ok(values)
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let _permit = self.requests.acquire().await;
        let value = self
            .http
            .json(
                self.http
                    .client
                    .post(&self.config.rpc_url)
                    .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})),
            )
            .await
            .with_context(|| format!("HyperCore cadence {method}"))?;
        ensure!(
            value["id"] == 1 && value.get("error").is_none(),
            "HyperCore cadence RPC failed"
        );
        value
            .get("result")
            .cloned()
            .context("Missing HyperCore cadence result")
    }

    async fn ensure_mainnet(&self) -> Result<()> {
        self.mainnet
            .get_or_try_init(|| async {
                let chain = self.rpc("eth_chainId", json!([])).await?;
                ensure!(
                    chain
                        .as_str()
                        .and_then(|s| u64::from_str_radix(s.strip_prefix("0x")?, 16).ok())
                        == Some(999),
                    "HyperCore cadence RPC must be Hyperliquid mainnet (chain ID 999)"
                );
                Ok::<_, anyhow::Error>(())
            })
            .await?;
        Ok(())
    }
}

#[async_trait]
impl ChainAdapter for Hyperliquid {
    fn wallet_addresses(&self) -> Vec<String> {
        self.config
            .wallets
            .iter()
            .map(|wallet| wallet.address.clone())
            .collect()
    }
    fn for_wallet(&self, wallet: &str) -> Option<std::sync::Arc<dyn ChainAdapter>> {
        let mut reader = self.clone();
        reader
            .config
            .wallets
            .retain(|configured| configured.address == wallet);
        if reader.config.wallets.is_empty() {
            return None;
        }
        Some(std::sync::Arc::new(reader))
    }

    fn activity_reader(
        self: std::sync::Arc<Self>,
        _config: &crate::config::ActivityConfig,
        _http: crate::http::Http,
    ) -> Result<Option<std::sync::Arc<dyn crate::activity::ActivityReader>>> {
        Ok(Some(crate::activity::native_reader(self)))
    }

    async fn bootstrap(&self) {
        let _ = crate::scheduling::settle(
            ("mainnet identity", self.ensure_mainnet()),
            ("perp venues", self.bootstrap_perp_dexes()),
        )
        .await;
    }

    async fn recent_transactions(
        &self,
        wallet: &str,
        limit: usize,
    ) -> Result<Vec<crate::activity::Transaction>> {
        self.recent_activity(wallet, limit).await
    }

    async fn head(&self) -> Result<u64> {
        self.ensure_mainnet().await?;
        let result = self
            .rpc(
                "eth_call",
                json!([
                    {"to":CORE_BLOCK_NUMBER,"data":"0x"},"latest"
                ]),
            )
            .await?;
        let encoded = result
            .as_str()
            .context("Invalid Core block-number result")?;
        ensure!(
            encoded.starts_with("0x") && encoded.len() == 66,
            "Invalid Core block-number ABI word"
        );
        let number = U256::from_str(encoded)?
            .try_into()
            .context("Core block number exceeds u64")?;
        ensure!(number > 0, "Core block number is zero");
        Ok(number)
    }

    async fn read_sources(&self, cursor: u64) -> Vec<SourceResult> {
        match self.refresh_snapshot(cursor).await {
            Ok(sources) => sources
                .into_iter()
                .map(|source| {
                    (
                        format!("hyperliquid/{}/{}", source.wallet, source.source),
                        Ok(source),
                    )
                })
                .collect(),
            Err(error) => vec![("hyperliquid/snapshot".into(), Err(error))],
        }
    }
}
