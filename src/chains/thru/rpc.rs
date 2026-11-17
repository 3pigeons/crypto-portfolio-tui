//! gRPC-Web requests and unary responses over the existing HTTP client.
use super::{Thru, proto};
use anyhow::{Context, Result, bail, ensure};
use prost::Message;
use std::{collections::BTreeSet, time::Duration};

const SERVICE: &str = "thru.services.v1.QueryService";
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

pub(super) use crate::http::BodyTooLarge as ResponseTooLarge;

/// An HTTP 200 does not prove RPC success: gRPC-Web carries status in a final
/// trailer frame. Reject missing trailers, extra messages and compressed frames.
fn unary_message(bytes: &[u8]) -> Result<(&[u8], u32)> {
    let mut remaining = bytes;
    let mut message = None;
    let mut status = None;
    while !remaining.is_empty() {
        ensure!(remaining.len() >= 5, "Truncated Thru gRPC frame");
        let flag = remaining[0];
        let length = u32::from_be_bytes(remaining[1..5].try_into().unwrap()) as usize;
        ensure!(length <= remaining.len() - 5, "Truncated Thru gRPC body");
        let frame = &remaining[5..5 + length];
        remaining = &remaining[5 + length..];
        match flag {
            0 => {
                ensure!(
                    status.is_none() && message.is_none(),
                    "Unexpected Thru unary response frame"
                );
                message = Some(frame);
            }
            0x80 => {
                ensure!(
                    status.is_none() && remaining.is_empty(),
                    "Unexpected Thru trailer order"
                );
                status = Some(trailer_status(frame)?);
            }
            _ => bail!("Unsupported Thru gRPC frame flags"),
        }
    }
    let status = status.context("Missing Thru RPC status trailer")?;
    if status != 0 {
        return Ok((&[], status));
    }
    Ok((
        message.context("Missing Thru RPC response message")?,
        status,
    ))
}

pub(super) fn trailer_status(frame: &[u8]) -> Result<u32> {
    let text = std::str::from_utf8(frame).context("Invalid Thru RPC trailers")?;
    let mut fields = BTreeSet::new();
    let mut status = None;
    for line in text.split("\r\n").filter(|l| !l.is_empty()) {
        let (name, value) = line.split_once(':').context("Malformed Thru RPC trailer")?;
        let name = name.to_ascii_lowercase();
        if name == "grpc-status" {
            status = Some(
                value
                    .trim()
                    .parse::<u32>()
                    .context("Invalid Thru RPC status")?,
            );
        }
        ensure!(fields.insert(name), "Duplicate Thru RPC trailer");
    }
    status.context("Missing Thru RPC status trailer")
}

pub(super) fn validate_rpc_headers(
    response: &reqwest::Response,
    method: &str,
) -> Result<Option<u32>> {
    ensure!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.split(';').next() == Some("application/grpc-web+proto")),
        "Thru {method}: unexpected response type"
    );
    response
        .headers()
        .get("grpc-status")
        .map(|value| {
            value
                .to_str()
                .context("Invalid Thru RPC status header")?
                .parse::<u32>()
                .context("Invalid Thru RPC status header")
        })
        .transpose()
}

impl Thru {
    pub(super) fn rpc_request(
        &self,
        service: &str,
        method: &str,
        body: Vec<u8>,
    ) -> reqwest::RequestBuilder {
        self.http
            .client
            .post(format!(
                "{}/{service}/{method}",
                self.config.rpc_url.trim_end_matches('/')
            ))
            .header("content-type", "application/grpc-web+proto")
            .header("accept", "application/grpc-web+proto")
            .header("x-grpc-web", "1")
            .body(body)
    }

    pub(super) async fn query<Req: Message, Res: Message + Default>(
        &self,
        method: &str,
        request: Req,
    ) -> Result<Res> {
        // Serialize logical calls. The shared transport learns provider pacing
        // from overload responses without a method-cost or quota table.
        let _operation = self.rpc_schedule.serialize("rpc").await;
        let policy = self.rpc_schedule.request(method_name(method), Some("rpc"));
        let message = request.encode_to_vec();
        let mut body = Vec::with_capacity(5 + message.len());
        body.push(0);
        body.extend_from_slice(&u32::try_from(message.len())?.to_be_bytes());
        body.extend_from_slice(&message);
        for attempt in 0..3 {
            if attempt > 0 {
                crate::scheduling::collection::retry()?;
            }
            let request = self.rpc_request(SERVICE, method, body.clone());
            let (response, bytes, mut _permit) = self
                .http
                .send_with_policy(request, Some(&policy), MAX_RESPONSE_BYTES)
                .await
                .with_context(|| format!("Thru {method}"))?;
            // Trailers-only errors can be sent as HTTP headers with an empty
            // body. The gateway uses this form for some betanet errors.
            let (message, status) = match validate_rpc_headers(&response, method)? {
                Some(status) => {
                    ensure!(
                        bytes.is_empty() && status != 0,
                        "Invalid Thru trailers-only response"
                    );
                    (&[][..], status)
                }
                None => unary_message(&bytes).with_context(|| format!("Thru {method}"))?,
            };
            if status == 8 {
                let delay = crate::http::retry_after(
                    response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()),
                    attempt,
                    std::time::SystemTime::now(),
                );
                _permit.backoff(delay, true).await;
            }
            if [8, 14].contains(&status) && attempt < 2 {
                drop(_permit);
                if status == 14 {
                    let _waiting = crate::scheduling::collection::Wait::new();
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                }
                continue;
            }
            // Provider messages may contain credential URLs. Report code only.
            ensure!(status == 0, "Thru {method}: gRPC status {status}");
            let result =
                Res::decode(message).with_context(|| format!("Invalid Thru {method} protobuf"))?;
            _permit.completed();
            return Ok(result);
        }
        unreachable!()
    }

    pub(super) async fn block(&self, slot: u64) -> Result<proto::BlockHeader> {
        let block: proto::Block = self
            .query(
                "GetBlock",
                proto::BlockRequest {
                    slot,
                    view: 1,
                    min_consensus: 3,
                },
            )
            .await?;
        let header = block.header.context("Missing Thru block header")?;
        ensure!(header.slot == slot, "Thru returned a different slot");
        // Older betanet block headers omit chain_id. GetChainInfo is mandatory.
        ensure!(
            header.chain_id == 0 || header.chain_id == 2,
            "Thru block is from a different network"
        );
        let hash = header
            .block_hash
            .as_ref()
            .context("Missing Thru block hash")?;
        ensure!(
            hash.value.len() == 32 && hash.value.iter().any(|b| *b != 0),
            "Invalid Thru block hash"
        );
        let timestamp = header
            .block_time
            .as_ref()
            .context("Missing Thru block time")?;
        ensure!(
            timestamp.seconds > 0
                && timestamp.seconds <= jiff::Timestamp::now().as_second() + 60
                && (0..1_000_000_000).contains(&timestamp.nanos),
            "Invalid Thru block time"
        );
        Ok(header)
    }
}

fn method_name(method: &str) -> &'static str {
    match method {
        "GetChainInfo" => "GetChainInfo",
        "GetHeight" => "GetHeight",
        "GetBlock" => "GetBlock",
        "BatchGetRawAccounts" => "BatchGetRawAccounts",
        "ListAccounts" => "ListAccounts",
        "ListTransactionsForAccount" => "ListTransactionsForAccount",
        "GetTransaction" => "GetTransaction",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn frame(flag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![flag];
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
        out
    }
    #[test]
    fn grpc_success_requires_one_complete_message_and_status_trailer() {
        let mut ok = frame(0, &[8, 2]);
        ok.extend(frame(0x80, b"grpc-status:0\r\n"));
        assert_eq!(unary_message(&ok).unwrap(), (&[8, 2][..], 0));
        for invalid in [
            frame(0, &[8, 2]),
            vec![0, 0],
            vec![0, 0, 0, 0, 3, 8],
            frame(1, &[8, 2]),
            [
                frame(0, &[]),
                frame(0, &[]),
                frame(0x80, b"grpc-status:0\r\n"),
            ]
            .concat(),
            [
                frame(0, &[]),
                frame(0x80, b"grpc-status:0\r\ngrpc-status:0\r\n"),
            ]
            .concat(),
        ] {
            assert!(unary_message(&invalid).is_err());
        }
        assert_eq!(
            unary_message(&frame(
                0x80,
                b"grpc-status:14\r\ngrpc-message:do-not-log\r\n"
            ))
            .unwrap()
            .1,
            14
        );
    }
}

#[cfg(test)]
mod admission_tests;
