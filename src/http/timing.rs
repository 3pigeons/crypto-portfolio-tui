//! Request progress follows admission through complete body consumption.
use super::*;
use crate::scheduling::collection::{self, Read};

pub(super) struct Transfer {
    read: Read,
    _attempt: collection::Attempt,
    completed: bool,
    provider: crate::scheduling::Endpoint,
    adapter: Option<crate::scheduling::Endpoint>,
    operation: crate::scheduling::Endpoint,
    started: tokio::time::Instant,
}
impl Transfer {
    pub fn new(
        read: Read,
        retry: bool,
        provider: crate::scheduling::Endpoint,
        adapter: Option<crate::scheduling::Endpoint>,
        operation: crate::scheduling::Endpoint,
    ) -> Result<Self> {
        let attempt = read.attempt(retry)?;
        Ok(Self {
            read,
            _attempt: attempt,
            completed: false,
            provider,
            adapter,
            operation,
            started: tokio::time::Instant::now(),
        })
    }
    pub fn started(&self) -> tokio::time::Instant {
        self.started
    }
    pub fn read(self) -> Read {
        self.read
    }
    pub fn completed(&mut self) {
        if !self.completed {
            self.provider.succeeded(self.started);
            self.operation.succeeded(self.started);
            if let Some(adapter) = &self.adapter {
                adapter.succeeded(self.started);
            }
            self.read.completed();
            collection::observed();
            self.completed = true;
        }
    }
}
impl ResponsePermits {
    pub(crate) fn release_capacity(&mut self) {
        self._permits.clear();
    }

    pub(crate) async fn backoff(&self, delay: Duration, throttled: bool) {
        if let Some(transfer) = &self.transfer {
            transfer
                .provider
                .request("rpc", None)
                .backoff_since(delay, throttled, transfer.started)
                .await;
            transfer
                .operation
                .request("operation", None)
                .backoff_since(delay, throttled, transfer.started)
                .await;
            if let Some(adapter) = &transfer.adapter {
                adapter
                    .request("rpc", None)
                    .backoff_since(delay, throttled, transfer.started)
                    .await;
            }
        }
    }
    pub(crate) fn completed(&mut self) {
        if let Some(transfer) = &mut self.transfer {
            transfer.completed();
        }
    }
    pub(super) fn json_completed(&mut self, value: &Value) {
        fn valid(value: &Value) -> bool {
            value.get("error").is_none_or(Value::is_null)
                && value
                    .get("code")
                    .and_then(Value::as_i64)
                    .is_none_or(|code| code == 0 || code == 200)
        }
        if valid(value) && value.as_array().is_none_or(|rows| rows.iter().all(valid)) {
            self.completed();
        }
    }
}

impl Http {
    pub(super) fn request_timeout(&self, request: &reqwest::Request) -> Duration {
        request.timeout().copied().unwrap_or_else(|| {
            Duration::from_secs(
                collection::current()
                    .map(|scope| scope.config)
                    .unwrap_or_default()
                    .request_timeout_seconds,
            )
        })
    }
}
