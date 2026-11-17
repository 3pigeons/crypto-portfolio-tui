//! All refresh calls use an EIP-1898 canonical block hash, including chunks.
use super::{
    Evm,
    abi::{ARBSYS, ArbSys, Call3, CallResult, MULTICALL, Multicall3},
};
use alloy_primitives::{Address, B256, U256, hex};
use alloy_sol_types::SolCall;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::str::FromStr;

#[derive(Debug)]
pub(super) struct RpcError {
    pub code: i64,
    pub range_rejected: bool,
}
impl std::fmt::Display for RpcError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "RPC error code {}", self.code)
    }
}
impl std::error::Error for RpcError {}

pub(in crate::chains) struct Block {
    pub number: u64,
    pub hash: B256,
    pub timestamp: u64,
}

#[derive(Clone)]
pub(super) struct BatchedMulticalls {
    pub reads: crate::scheduling::ReadBatch<Call3, CallResult>,
    pub number: u64,
    pub hash: B256,
}
pub(super) fn quantity(value: &Value) -> Result<u64> {
    let hex = value
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .context("Invalid EVM quantity")?;
    u64::from_str_radix(hex, 16).context("EVM quantity exceeds u64")
}

impl Evm {
    pub(crate) async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let _queue = match &self.rpc_queue {
            Some(queue) => Some(queue.acquire().await),
            None => None,
        };
        let body = self
            .http
            .json_rpc(
                self.http
                    .client
                    .post(&self.config.rpc_url)
                    .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":&params})),
            )
            .await
            .with_context(|| format!("EVM {method}"))?;
        if let Some(error) = body.get("error") {
            let code = error["code"].as_i64().unwrap_or_default();
            // -32005 is also used for rate limits. Classify the cause
            // without exposing provider text, which may contain URLs.
            let message = error["message"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let rate_limit = [
                "rate limit",
                "rate-limit",
                "rate_limit",
                "too many requests",
                "quota",
                "credits",
            ]
            .iter()
            .any(|hint| message.contains(hint));
            let gateway_log_limit = method == "eth_getLogs"
                && matches!(code, 35 | 38)
                && !rate_limit
                && (message.contains("range") || message.contains("logs"))
                && (message.contains("limit")
                    || message.contains("over")
                    || message.contains("exceed"));
            let range_rejected = !rate_limit
                && code != 429
                && (matches!(code, -32602 | -32701 | -32005) || gateway_log_limit);
            // Provider text may contain credential URLs; never echo it.
            return Err(RpcError {
                code,
                range_rejected,
            })
            .with_context(|| format!("EVM {method}"));
        }
        ensure!(body["id"] == 1, "EVM {method}: unexpected response ID");
        body.get("result")
            .cloned()
            .with_context(|| format!("EVM {method}: missing result"))
    }

    pub(in crate::chains) async fn block(&self, number: u64) -> Result<Block> {
        let value = self
            .rpc(
                "eth_getBlockByNumber",
                json!([format!("0x{number:x}"), false]),
            )
            .await?;
        let actual = quantity(&value["number"])?;
        ensure!(actual == number, "EVM returned a different block number");
        let hash = B256::from_str(
            value["hash"]
                .as_str()
                .context("Missing Ethereum block hash")?,
        )
        .context("Invalid EVM block hash")?;
        ensure!(hash != B256::ZERO, "EVM returned a zero block hash");
        let timestamp = quantity(&value["timestamp"])?;
        ensure!(
            timestamp > 0 && timestamp <= jiff::Timestamp::now().as_second() as u64 + 60,
            "Invalid EVM block timestamp"
        );
        Ok(Block {
            number,
            hash,
            timestamp,
        })
    }

    pub(in crate::chains) async fn multicall(
        &self,
        calls: &[Call3],
        block: &Block,
    ) -> Result<Vec<CallResult>> {
        if let Some(batch) = &self.multicall_batch {
            ensure!(
                batch.number == block.number && batch.hash == block.hash,
                "Cannot batch EVM reads from different blocks"
            );
            return batch.reads.read(calls.to_vec()).await;
        }
        self.execute_multicall(calls, block).await
    }

    pub(super) async fn execute_multicall(
        &self,
        calls: &[Call3],
        block: &Block,
    ) -> Result<Vec<CallResult>> {
        let target = Address::from_str(MULTICALL)?;
        let mut results = Vec::with_capacity(calls.len());
        // Serial chunks are efficient on public endpoints. Hash pinning keeps
        // them coherent even if newer blocks arrive between requests.
        for chunk in calls.chunks(self.config.multicall_batch_size) {
            let mut batch = vec![
                Call3 {
                    target,
                    allowFailure: false,
                    callData: Multicall3::getChainIdCall {}.abi_encode().into(),
                },
                if self.network.uses_arbitrum_block_numbers() {
                    Call3 {
                        target: Address::from_str(ARBSYS)?,
                        allowFailure: false,
                        callData: ArbSys::arbBlockNumberCall {}.abi_encode().into(),
                    }
                } else {
                    Call3 {
                        target,
                        allowFailure: false,
                        callData: Multicall3::getBlockNumberCall {}.abi_encode().into(),
                    }
                },
            ];
            batch.extend_from_slice(chunk);
            let data = Multicall3::aggregate3Call { calls: batch }.abi_encode();
            let value = self
                .rpc(
                    "eth_call",
                    json!([
                        {"to":MULTICALL,"data":hex::encode_prefixed(data)},
                        {"blockHash":format!("{:#x}", block.hash),"requireCanonical":true}
                    ]),
                )
                .await?;
            let bytes = hex::decode(value.as_str().context("Invalid Multicall response")?)
                .context("Invalid Multicall hex")?;
            let decoded = Multicall3::aggregate3Call::abi_decode_returns_validate(&bytes)?;
            ensure!(
                decoded.len() == chunk.len() + 2,
                "Incomplete EVM Multicall response"
            );
            ensure!(
                decoded[0].success && decoded[1].success,
                "EVM Multicall context reads failed"
            );
            ensure!(
                Multicall3::getChainIdCall::abi_decode_returns_validate(&decoded[0].returnData)?
                    == U256::from(self.network.chain_id()),
                "EVM Multicall returned a different chain"
            );
            let observed_block = if self.network.uses_arbitrum_block_numbers() {
                ArbSys::arbBlockNumberCall::abi_decode_returns_validate(&decoded[1].returnData)?
            } else {
                Multicall3::getBlockNumberCall::abi_decode_returns_validate(&decoded[1].returnData)?
            };
            ensure!(
                observed_block == U256::from(block.number),
                "EVM Multicall returned a different block"
            );
            results.extend(decoded.into_iter().skip(2));
        }
        Ok(results)
    }
}
