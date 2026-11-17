//! Transport retry decisions. Empty values are successful results; only
//! explicit overload responses get the longer congestion retry allowance.
use serde_json::Value;
use std::time::Duration;

pub(super) struct Attempts {
    single: bool,
    index: u32,
    failures: u8,
    throttles: u8,
}
impl Attempts {
    pub fn new(single: bool) -> Self {
        Self {
            single,
            index: 0,
            failures: 0,
            throttles: 0,
        }
    }
    pub fn index(&self) -> u32 {
        self.index
    }
    pub fn delay(&self) -> Duration {
        Duration::from_secs((1u64 << self.index.min(6)).min(60))
    }
    pub fn retry(&mut self, throttled: bool) -> bool {
        if throttled {
            self.throttles += 1;
        } else {
            self.failures += 1;
        }
        if self.single || self.throttles >= 8 || self.failures >= 3 {
            return false;
        }
        self.index += 1;
        true
    }
}
#[derive(Debug)]
pub(super) struct RpcThrottle;
impl std::fmt::Display for RpcThrottle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Upstream RPC throttling persisted after bounded retries")
    }
}
impl std::error::Error for RpcThrottle {}

pub(super) fn throttled(value: &Value) -> bool {
    if let Some(rows) = value.as_array() {
        return rows.iter().any(throttled);
    }
    let error = match value.get("error") {
        Some(error) if !error.is_null() => error,
        _ if value["code"]
            .as_i64()
            .is_some_and(|code| ![0, 200].contains(&code)) =>
        {
            value
        }
        _ if value["status"]
            .as_str()
            .is_some_and(|status| ["0", "error"].contains(&status))
            || value["success"] == false =>
        {
            value
        }
        _ => return false,
    };
    if error["code"].as_i64() == Some(429) {
        return true;
    }
    // Never retain or display provider text. Range rejection, empty results,
    // unsupported methods and minimum-context-slot errors are not overload.
    [
        error["message"].as_str(),
        error.as_str(),
        error["result"].as_str(),
    ]
    .into_iter()
    .flatten()
    .any(|text| {
        let text = text.to_ascii_lowercase();
        [
            "rate limit",
            "rate-limit",
            "rate_limit",
            "too many requests",
            "quota exceeded",
            "quota exhausted",
        ]
        .iter()
        .any(|hint| text.contains(hint))
    })
}

pub(super) fn transient_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504)
}
pub(super) fn overload_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 429 | 503)
}
pub(crate) fn retryable(error: &anyhow::Error) -> Option<bool> {
    if let Some(status) = error.downcast_ref::<super::HttpStatusError>() {
        return transient_status(status.0).then(|| overload_status(status.0));
    }
    error.downcast_ref::<reqwest::Error>().map(|_| false)
}
pub(super) async fn feedback(
    provider: &crate::scheduling::Request<'_>,
    policy: Option<&dyn crate::scheduling::RequestPolicy>,
    operation: &crate::scheduling::Endpoint,
    delay: Duration,
    throttled: bool,
    admitted_at: tokio::time::Instant,
) {
    provider.backoff_since(delay, throttled, admitted_at).await;
    operation
        .request("operation", None)
        .backoff_since(delay, throttled, admitted_at)
        .await;
    if let Some(policy) = policy {
        policy
            .admission()
            .backoff_since(delay, throttled, admitted_at)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn empty_success_range_rejection_and_unsupported_methods_are_not_congestion() {
        for value in [
            json!([]),
            json!({"result":[]}),
            json!({"result":null}),
            json!({"status":"0","message":"No records found","result":[]}),
            json!({"status":"1","result":"rate limit"}),
            json!({"code":200,"accounts":[]}),
            json!({"error":{"code":-32601,"message":"method unavailable"}}),
            json!({"error":{"code":-32005,"message":"block range limit exceeded"}}),
            json!({"error":{"code":-32016,"message":"minimum context slot not reached"}}),
        ] {
            assert!(!throttled(&value));
        }
        for value in [
            json!({"error":{"code":429}}),
            json!({"code":429}),
            json!({"status":"0","message":"NOTOK","result":"Max rate limit reached"}),
            json!([{ "error":{"code":-32005,"message":"Rate limit exceeded"}}]),
        ] {
            assert!(throttled(&value));
        }
    }
    #[test]
    fn retries_distinguish_single_attempt_transient_failure_and_backpressure() {
        assert!(!Attempts::new(true).retry(true));
        let mut transient = Attempts::new(false);
        assert!(transient.retry(false));
        assert!(transient.retry(false));
        assert!(!transient.retry(false));
        let mut busy = Attempts::new(false);
        for seconds in [1, 2, 4, 8, 16, 32, 60] {
            assert_eq!(busy.delay(), Duration::from_secs(seconds));
            assert!(busy.retry(true));
        }
        assert_eq!(busy.delay(), Duration::from_secs(60));
        assert!(!busy.retry(true));
    }
}
