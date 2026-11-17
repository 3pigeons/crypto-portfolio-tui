//! Validate every required account chunk and retain its observation bounds.
//! Independent RPC calls can observe different slots.
mod parts;
mod slots;
use crate::chains::solana::Solana;
use anyhow::{Context, Result, bail, ensure};
use parts::SnapshotParts;
use serde_json::{Value, json};
pub(crate) use slots::{COVERAGE_NOTICE, Slots};
use std::{collections::BTreeSet, sync::atomic::Ordering};

const ACCOUNTS_PER_CALL: usize = 100;
const MIN_CONTEXT_ATTEMPTS: usize = 4;

impl Solana {
    /// Read every required account. Above the per-call limit, retain completed
    /// chunks at their actual slots without retrying successful reads to align.
    pub async fn account_snapshot(&self, keys: &[String], minimum_slot: u64) -> Result<Value> {
        ensure!(!keys.is_empty(), "Empty account snapshot inventory");
        ensure!(
            keys.iter().collect::<BTreeSet<_>>().len() == keys.len(),
            "Duplicate account in snapshot inventory"
        );
        let chunks = keys.chunks(ACCOUNTS_PER_CALL).collect::<Vec<_>>();
        self.rpc_schedule
            .record("snapshot_accounts", keys.len() as u64);
        self.rpc_schedule
            .record("snapshot_chunks", chunks.len() as u64);
        if chunks.len() == 1 {
            self.rpc_schedule.record("snapshot_rounds", 1);
            let result = self
                .rpc(
                    "getMultipleAccounts",
                    self.snapshot_params(keys, minimum_slot),
                )
                .await?;
            checked_part(&result, keys.len(), minimum_slot)?;
            return Ok(result);
        }
        let mut parts = SnapshotParts::new(chunks.len(), minimum_slot);
        let attempts = MIN_CONTEXT_ATTEMPTS;
        let mut batch_supported = self.snapshot_batches.load(Ordering::Relaxed);
        let mut last_slots = BTreeSet::new();
        let mut attempt = 0;
        let mut batch_throttles = 0;
        while attempt < attempts {
            let mut probe_only = false;
            self.rpc_schedule.record("snapshot_rounds", 1);
            let mut replies = None;
            let pending = parts.pending();
            let requested_slot = parts.minimum_slot();
            let request = pending
                .iter()
                .enumerate()
                .map(|(i, &chunk)| {
                    json!({
                        "jsonrpc":"2.0", "id":i+1, "method":"getMultipleAccounts",
                        "params":self.snapshot_params(chunks[chunk], requested_slot)
                    })
                })
                .collect::<Vec<_>>();
            if batch_supported {
                match self.snapshot_batch_once(&request).await {
                    Ok(body)
                        if body["error"]["code"].as_i64() == Some(429)
                            || body.as_array().is_some_and(|entries| {
                                !entries.is_empty()
                                    && entries
                                        .iter()
                                        .all(|r| r["error"]["code"].as_i64() == Some(429))
                            }) =>
                    {
                        batch_throttles += 1;
                        if batch_throttles >= 2 {
                            // Some public providers reject account arrays with
                            // 429 even when individual calls work. Fall back
                            // under the same pacing for this snapshot only.
                            batch_supported = false;
                        } else {
                            probe_only = true;
                        }
                    }
                    Ok(body)
                        if body["error"]["code"]
                            .as_i64()
                            .is_some_and(|c| [-32600, -32601].contains(&c)) =>
                    {
                        batch_supported = false;
                        self.snapshot_batches.store(false, Ordering::Relaxed);
                    }
                    Ok(body) => {
                        if let Some(code) = body.get("error").and_then(|v| v["code"].as_i64()) {
                            if code != -32016 {
                                bail!("Solana account batch: RPC error code {code}");
                            }
                        } else {
                            let entries = body
                                .as_array()
                                .context("Invalid account batch response; expected an array")?;
                            ensure!(
                                entries.len() == pending.len(),
                                "Incomplete account batch response: requested {} chunks, received {}",
                                pending.len(),
                                entries.len()
                            );
                            let mut ordered = vec![None; pending.len()];
                            for entry in entries {
                                let id = entry["id"]
                                    .as_u64()
                                    .context("Missing/invalid account batch response ID")?;
                                ensure!(
                                    id > 0 && id <= pending.len() as u64,
                                    "Unexpected account batch response ID"
                                );
                                let index = id as usize - 1;
                                ensure!(
                                    ordered[index].is_none(),
                                    "Duplicate account batch response ID"
                                );
                                ordered[index] = Some(entry.clone());
                            }
                            replies = Some(
                                ordered
                                    .into_iter()
                                    .map(|v| v.context("Missing account batch response ID"))
                                    .collect::<Result<Vec<_>>>()?,
                            );
                        }
                    }
                    Err(error)
                        if [
                            "Upstream HTTP 400",
                            "Upstream HTTP 405",
                            "Upstream HTTP 413",
                        ]
                        .iter()
                        .any(|prefix| error.to_string().starts_with(prefix)) =>
                    {
                        batch_supported = false;
                        self.snapshot_batches.store(false, Ordering::Relaxed);
                    }
                    Err(error)
                        if error
                            .downcast_ref::<crate::http::HttpStatusError>()
                            .is_some_and(|status| {
                                status.0 == reqwest::StatusCode::TOO_MANY_REQUESTS
                            }) =>
                    {
                        batch_throttles += 1;
                        if batch_throttles >= 2 {
                            batch_supported = false;
                        } else {
                            probe_only = true;
                        }
                    }
                    Err(error) if attempt + 1 < attempts && retryable_transport(&error) => {}
                    Err(error) => return Err(error).context("Solana account batch"),
                }
            }
            // Capability probes returned no state. Keep the required
            // account-read attempts available after negotiation has completed.
            if probe_only {
                continue;
            }
            if !batch_supported {
                // Each member passes shared adaptive admission. A bounded
                // burst can overlap reads, but no chunk bypasses provider pacing
                // or consumes another chunk's response/retry allowance.
                match self.snapshot_parts(&request).await {
                    Ok(parts) => replies = Some(parts),
                    Err(error) => return Err(error).context("Solana account chunks"),
                }
            }
            if let Some(replies) = replies {
                let mut retry = false;
                last_slots.clear();
                for (index, reply) in pending.iter().copied().zip(replies) {
                    if let Some(error) = reply.get("error") {
                        let code = error["code"]
                            .as_i64()
                            .context("Missing account batch error code")?;
                        if code == -32016 {
                            retry = true;
                            continue;
                        }
                        if code == 429 {
                            retry = true;
                            continue;
                        }
                        // Never echo provider messages, which can contain credentials.
                        bail!("Solana account batch: RPC error code {code}");
                    }
                    let result = reply
                        .get("result")
                        .context("Missing account batch result")?;
                    let (slot, part) = checked_part(result, chunks[index].len(), requested_slot)?;
                    last_slots.insert(slot);
                    parts.include(index, slot, part);
                }
                if batch_throttles >= 2 && !retry {
                    // Valid individual replies confirm a usable request format,
                    // independently of their returned observation slots.
                    // Do not repeat rejected arrays on the next refresh.
                    self.snapshot_batches.store(false, Ordering::Relaxed);
                }
                if let Some(snapshot) = parts.finish() {
                    return Ok(snapshot);
                }
            }
            attempt += 1;
            // Only missing/minimum-context-slot replies require another round.
            // Sending intervals and overload backoff remain shared HTTP policy.
        }
        bail!(
            "Could not read all {} accounts across {} RPC chunks at or above discovery after {attempts} attempts (last slots: {last_slots:?}); no incomplete snapshot was published",
            keys.len(),
            chunks.len()
        )
    }

    fn snapshot_params(&self, keys: &[String], minimum_slot: u64) -> Value {
        json!([keys,{"encoding":"jsonParsed","commitment":self.config.commitment,"minContextSlot":minimum_slot}])
    }
}

fn retryable_transport(error: &anyhow::Error) -> bool {
    crate::http::retryable(error).is_some()
}

fn checked_part(result: &Value, expected: usize, minimum_slot: u64) -> Result<(u64, &[Value])> {
    let slot = result["context"]["slot"]
        .as_u64()
        .context("Account snapshot missing context slot")?;
    ensure!(
        slot >= minimum_slot,
        "Snapshot node returned an older slot than discovery"
    );
    let values = result["value"]
        .as_array()
        .context("Invalid account snapshot response")?;
    ensure!(
        values.len() == expected,
        "Incomplete account snapshot: requested {expected}, received {}",
        values.len()
    );
    Ok((slot, values))
}
