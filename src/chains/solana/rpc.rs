//! RPC transport and request-budget integration for every Solana reader.
use super::Solana;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;

impl Solana {
    /// Session totals of HTTP attempts by RPC method, including transport
    /// retries. Snapshot arrays are reported separately, once per HTTP attempt.
    /// `snapshot_accounts`, `snapshot_chunks` and `snapshot_rounds` count final
    /// snapshot inventory/attempt work, independently of discovery and pricing.
    pub fn rpc_statistics(&self) -> BTreeMap<&'static str, u64> {
        self.rpc_schedule.statistics()
    }

    fn rpc_request(&self, method: &str) -> crate::scheduling::Request<'_> {
        let name = match method {
            "getProgramAccounts" => "getProgramAccounts",
            "getMultipleAccounts" => "getMultipleAccounts",
            "getTokenAccountsByOwner" => "getTokenAccountsByOwner",
            "getSlot" => "getSlot",
            "getSignaturesForAddress" => "getSignaturesForAddress",
            "getTransaction" => "getTransaction",
            "snapshot_batch" => "snapshot_batch",
            _ => "other",
        };
        self.rpc_schedule.request(
            name,
            (method == "getProgramAccounts").then_some("program_scan"),
        )
    }

    pub async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        // Queue expensive scans across all protocols. The final account chunks
        // use independent adaptive admission and may observe different slots.
        let _program_scan = if method == "getProgramAccounts" {
            Some(self.rpc_schedule.serialize("program_scan").await)
        } else {
            None
        };
        let policy = self.rpc_request(method);
        for attempt in 0..4 {
            if attempt > 0 {
                crate::scheduling::collection::retry()?;
            }
            let body =
                self.http
                    .json_with_policy(
                        self.http.client.post(&self.config.rpc_url).json(
                            &json!({"jsonrpc":"2.0", "id":1, "method":method, "params":&params}),
                        ),
                        Some(&policy),
                    )
                    .await
                    .with_context(|| format!("Solana {method}"))?;
            if let Some(error) = body.get("error") {
                // Load-balanced RPC nodes can lag a slot already observed during
                // discovery. Retry the exact same lower bound, never weaken it.
                if error["code"].as_i64() == Some(-32016) && attempt < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(500 << attempt)).await;
                    continue;
                }
                // Provider messages can include credential URLs, so report the code only.
                bail!("Solana {method}: RPC error code {}", error["code"]);
            }
            return body
                .get("result")
                .cloned()
                .with_context(|| format!("Solana {method}: missing result"));
        }
        unreachable!()
    }

    /// Large snapshot batches share the same concurrency/cooldown budget as
    /// individual RPC calls. Unsupported batches are handled by the snapshot
    /// reader immediately rather than retried by the HTTP transport.
    pub(crate) async fn snapshot_batch_once(&self, requests: &[Value]) -> Result<Value> {
        let policy = self.rpc_request("snapshot_batch");
        self.http
            .json_once_with_policy(
                self.http.client.post(&self.config.rpc_url).json(requests),
                Some(&policy),
            )
            .await
    }

    pub(crate) async fn snapshot_parts(&self, requests: &[Value]) -> Result<Vec<Value>> {
        let policy = self.rpc_request("getMultipleAccounts");
        let replies = self
            .http
            .json_read_group(
                requests
                    .iter()
                    .map(|request| self.http.client.post(&self.config.rpc_url).json(request))
                    .collect(),
                &policy,
            )
            .await?
            .into_iter()
            .map(|reply| reply.value)
            .collect::<Vec<_>>();
        for (request, reply) in requests.iter().zip(&replies) {
            ensure!(
                reply["id"] == request["id"],
                "Unexpected account chunk response ID"
            );
        }
        Ok(replies)
    }

    pub async fn slot(&self) -> Result<u64> {
        self.rpc("getSlot", json!([{"commitment":self.config.commitment}]))
            .await?
            .as_u64()
            .context("Invalid slot")
    }
}
