use crate::scheduling::Permit;
use anyhow::{Context, Result};
use reqwest::{Client, RequestBuilder, StatusCode};
use serde_json::Value;
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime},
};

use crate::scheduling::{Providers, RequestPolicy};

mod cohort;
pub(crate) use cohort::Received;
mod operation;
mod retry;
mod timing;
pub(crate) use retry::retryable;
use retry::{Attempts, RpcThrottle};
use timing::Transfer;

/// Preserve the status for retry decisions without retaining a provider URL
/// or response body in user-facing diagnostics.
#[derive(Debug)]
pub(crate) struct HttpStatusError(pub StatusCode);
impl std::fmt::Display for HttpStatusError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Upstream HTTP {}", self.0)
    }
}
impl std::error::Error for HttpStatusError {}

#[derive(Clone)]
pub struct Http {
    pub client: Client,
    providers: Arc<Providers>,
}

/// All admission permits live until the response body is consumed.
pub(crate) struct ResponsePermits {
    _permits: Vec<Permit>,
    transfer: Option<Transfer>,
}

pub(crate) fn retry_after(value: Option<&str>, attempt: u32, now: SystemTime) -> Duration {
    value
        .and_then(|value| {
            value
                .trim()
                .parse::<u64>()
                .ok()
                .map(Duration::from_secs)
                .or_else(|| {
                    httpdate::parse_http_date(value)
                        .ok()
                        .map(|date| date.duration_since(now).unwrap_or_default())
                })
        })
        .filter(|delay| tokio::time::Instant::now().checked_add(*delay).is_some())
        .unwrap_or_else(|| Duration::from_secs((1u64 << attempt.min(6)).min(60)))
        .max(Duration::from_secs(1))
}

impl Http {
    /// A named provider policy shared by independent adapters and wallet readers.
    /// Only the URL origin is retained; credentials and paths are discarded.
    pub(crate) fn provider_policy(
        &self,
        url: &str,
        name: &'static str,
        create: impl FnOnce() -> crate::scheduling::Endpoint,
    ) -> Result<crate::scheduling::Endpoint> {
        let url = reqwest::Url::parse(url).context("Invalid provider policy URL")?;
        Ok(self
            .providers
            .policy(url.origin().ascii_serialization(), name, create))
    }
    pub fn new() -> Result<Self> {
        static PROVIDERS: OnceLock<Arc<Providers>> = OnceLock::new();
        Ok(Self {
            providers: PROVIDERS
                .get_or_init(|| Arc::new(Providers::default()))
                .clone(),
            client: Client::builder()
                .user_agent("crypto-portfolio-tui/0.1")
                .build()?,
        })
    }

    pub async fn json(&self, request: RequestBuilder) -> Result<Value> {
        self.json_with_policy(request, None).await
    }

    /// Some gateways return JSON-RPC errors with HTTP 400. Only matching,
    /// bounded error envelopes are accepted; error-page text stays private.
    pub(crate) async fn json_rpc(&self, request: RequestBuilder) -> Result<Value> {
        self.read_json(request, None, true, 3).await
    }

    pub(crate) async fn json_with_policy(
        &self,
        request: RequestBuilder,
        policy: Option<&dyn RequestPolicy>,
    ) -> Result<Value> {
        self.read_json(request, policy, false, 3).await
    }

    async fn read_json(
        &self,
        request: RequestBuilder,
        policy: Option<&dyn RequestPolicy>,
        rpc: bool,
        attempts: u32,
    ) -> Result<Value> {
        match self
            .exchange(request, policy, ResponseBody::Json(rpc), attempts)
            .await?
        {
            Reply::Json(value) => Ok(value),
            Reply::Raw(..) => unreachable!("JSON exchange"),
        }
    }

    /// Binary body transfers share retries; callers retain admission through decoding.
    pub(crate) async fn send_with_policy(
        &self,
        request: RequestBuilder,
        policy: Option<&dyn RequestPolicy>,
        maximum_bytes: usize,
    ) -> Result<(reqwest::Response, Vec<u8>, ResponsePermits)> {
        match self
            .exchange(request, policy, ResponseBody::Bytes(maximum_bytes), 3)
            .await?
        {
            Reply::Raw(response) => Ok(*response),
            Reply::Json(..) => unreachable!("Raw exchange"),
        }
    }

    /// Admit the stream request through the same budgets as a unary call.
    /// The timeout covers response headers. The caller bounds stream reads
    /// and releases handshake capacity as soon as the headers arrive.
    pub(crate) async fn open_stream_with_policy(
        &self,
        request: RequestBuilder,
        policy: &dyn RequestPolicy,
        timeout: Duration,
    ) -> Result<(reqwest::Response, ResponsePermits)> {
        match self
            .exchange(request, Some(policy), ResponseBody::Stream(timeout), 1)
            .await?
        {
            Reply::Raw(response) => {
                let (response, _, permits) = *response;
                Ok((response, permits))
            }
            Reply::Json(..) => unreachable!("Stream exchange"),
        }
    }

    fn exchange<'a>(
        &'a self,
        request: RequestBuilder,
        policy: Option<&'a dyn RequestPolicy>,
        body: ResponseBody,
        attempts: u32,
    ) -> futures_util::future::BoxFuture<'a, Result<Reply>> {
        // Nested EVM readers compose many HTTP futures. Keep retry state on
        // the heap so their construction fits a normal worker thread's stack.
        Box::pin(self.exchange_attempts(request, policy, body, attempts))
    }

    async fn exchange_attempts(
        &self,
        request: RequestBuilder,
        policy: Option<&dyn RequestPolicy>,
        body: ResponseBody,
        attempts: u32,
    ) -> Result<Reply> {
        let request = request.build().map_err(|error| error.without_url())?;
        let endpoint = self
            .providers
            .endpoint(request.url().origin().ascii_serialization());
        let mut provider = endpoint.request("http", None);
        if policy.is_some_and(|policy| policy.admission().is_burst()) {
            provider = provider.burst();
        }
        let operation = self.operation(&request, policy);
        let mut operation_request = operation.request("operation", None);
        if provider.is_burst() {
            operation_request = operation_request.burst();
        }
        let mut read = Some(crate::scheduling::collection::Read::new());
        let mut retries = Attempts::new(attempts == 1);
        loop {
            let attempt = retries.index();
            let mut permits = ResponsePermits {
                _permits: provider
                    .before_attempt_with_operation(policy, Some(&operation_request))
                    .await,
                transfer: Some(Transfer::new(
                    read.take().expect("Read retained across retries"),
                    attempt > 0,
                    endpoint.clone(),
                    policy.map(|policy| policy.admission().endpoint()),
                    operation.clone(),
                )?),
            };
            let admitted_at = permits.transfer.as_ref().expect("Live transfer").started();
            let mut outbound = request.try_clone().context("Cannot retry request")?;
            let result = match body {
                ResponseBody::Stream(timeout) => {
                    *outbound.timeout_mut() = None;
                    tokio::time::timeout(timeout, self.client.execute(outbound))
                        .await
                        .context("Upstream stream handshake timed out")?
                }
                _ => {
                    *outbound.timeout_mut() = Some(self.request_timeout(&request));
                    self.client.execute(outbound).await
                }
            };
            let mut delay = retries.delay();
            let mut quota = false;
            let mut feedback_applied = false;
            let error = match result {
                Ok(mut response) => {
                    let status = response.status();
                    if retry::transient_status(status) {
                        delay = retry_after(
                            response
                                .headers()
                                .get("retry-after")
                                .and_then(|v| v.to_str().ok()),
                            attempt,
                            SystemTime::now(),
                        );
                        quota = retry::overload_status(status);
                        retry::feedback(&provider, policy, &operation, delay, quota, admitted_at)
                            .await;
                        feedback_applied = true;
                        anyhow::Error::new(HttpStatusError(status))
                    } else if !(status.is_success()
                        || matches!(body, ResponseBody::Json(true))
                            && status == StatusCode::BAD_REQUEST)
                    {
                        return Err(HttpStatusError(status).into());
                    } else if let ResponseBody::Json(rpc) = body {
                        // Body transport failures use this same attempt allowance.
                        // A complete but invalid JSON document is not retried.
                        match json_body(response, rpc).await {
                            Ok(value) if retry::throttled(&value) => {
                                retry::feedback(
                                    &provider,
                                    policy,
                                    &operation,
                                    delay,
                                    true,
                                    admitted_at,
                                )
                                .await;
                                if attempts == 1 {
                                    return Ok(Reply::Json(value));
                                }
                                feedback_applied = true;
                                quota = true;
                                RpcThrottle.into()
                            }
                            Ok(value) => {
                                permits.json_completed(&value);
                                return Ok(Reply::Json(value));
                            }
                            Err(error) if error.downcast_ref::<reqwest::Error>().is_some() => error,
                            Err(error) => return Err(error),
                        }
                    } else if matches!(body, ResponseBody::Stream(_)) {
                        return Ok(Reply::Raw(Box::new((response, Vec::new(), permits))));
                    } else {
                        let ResponseBody::Bytes(limit) = body else {
                            unreachable!("Binary exchange")
                        };
                        match bounded_body(&mut response, limit).await {
                            Ok(bytes) => {
                                return Ok(Reply::Raw(Box::new((response, bytes, permits))));
                            }
                            Err(error) if error.downcast_ref::<reqwest::Error>().is_some() => error,
                            Err(error) => return Err(error),
                        }
                    }
                }
                Err(error) => {
                    retry::feedback(&provider, policy, &operation, delay, false, admitted_at).await;
                    feedback_applied = true;
                    anyhow::Error::new(error.without_url()).context("Upstream request failed")
                }
            };
            if !retries.retry(quota) {
                return Err(error);
            }
            read = permits.transfer.take().map(Transfer::read);
            drop(permits);
            // Header/status failures already impose a shared cooldown. Body
            // transfer failures use the same path before the next admission.
            if !feedback_applied {
                retry::feedback(&provider, policy, &operation, delay, false, admitted_at).await;
            }
        }
    }

    /// RPC-level throttling shares the same provider budget as HTTP 429s.
    /// Only the URL origin is retained; paths and credentials are discarded.
    /// A batch capability probe must expose rejection immediately so the caller
    /// can use individual requests instead of repeating an unsupported batch.
    pub(crate) async fn json_once_with_policy(
        &self,
        request: RequestBuilder,
        policy: Option<&dyn RequestPolicy>,
    ) -> Result<Value> {
        self.read_json(request, policy, false, 1).await
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod timing_tests;

#[derive(Clone, Copy)]
enum ResponseBody {
    Json(bool),
    Bytes(usize),
    Stream(Duration),
}

#[derive(Debug)]
pub(crate) struct BodyTooLarge;
impl std::fmt::Display for BodyTooLarge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Upstream response is oversized")
    }
}
impl std::error::Error for BodyTooLarge {}

async fn bounded_body(response: &mut reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|bytes| bytes > limit as u64)
    {
        return Err(BodyTooLarge.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| error.without_url())
        .context("Upstream response body failed")?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(BodyTooLarge.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

enum Reply {
    Raw(Box<(reqwest::Response, Vec<u8>, ResponsePermits)>),
    Json(Value),
}

async fn json_body(mut response: reqwest::Response, rpc: bool) -> Result<Value> {
    if rpc && response.status() == StatusCode::BAD_REQUEST {
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| error.without_url())
            .context("Upstream response body failed")?
        {
            if bytes.len() + chunk.len() > 64 * 1024 {
                return Err(HttpStatusError(StatusCode::BAD_REQUEST).into());
            }
            bytes.extend_from_slice(&chunk);
        }
        if let Ok(body) = serde_json::from_slice::<Value>(&bytes)
            && body["id"] == 1
            && body["jsonrpc"] == "2.0"
            && body["error"]["code"].as_i64().is_some()
            && body["error"]["message"].is_string()
            && body.get("result").is_none()
        {
            return Ok(body);
        }
        return Err(HttpStatusError(StatusCode::BAD_REQUEST).into());
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| error.without_url())
        .context("Upstream response body failed")?;
    serde_json::from_slice(&bytes).context("Invalid upstream JSON")
}
