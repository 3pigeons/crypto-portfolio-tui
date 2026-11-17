//! One gRPC-Web subscription per active tracker worker. Snapshot amounts still
//! come from the normal guarded, slot-pinned reads.
use super::{
    Thru, proto,
    rpc::{trailer_status, validate_rpc_headers},
};
use crate::http::{HttpStatusError, retry_after};
use anyhow::{Context, Result, bail, ensure};
use prost::Message;
use std::time::{Duration, SystemTime};
use tokio::{sync::watch, time};

const SERVICE: &str = "thru.services.v1.StreamingService";
const METHOD: &str = "StreamHeight";
const MAX_FRAME_BYTES: usize = 64 * 1024;

impl Thru {
    pub(super) async fn follow_finalized_heights(
        &self,
        latest: watch::Sender<Option<u64>>,
        timeout: Duration,
    ) {
        let mut attempt = 0u32;
        loop {
            let result = self
                .read_height_stream(&latest, timeout, &mut attempt)
                .await;
            latest.send_if_modified(|head| head.take().is_some());
            if unavailable_method(&result) {
                // A custom endpoint can implement only QueryService.
                return;
            }
            time::sleep(retry_after(None, attempt, SystemTime::now())).await;
            attempt = attempt.saturating_add(1);
        }
    }

    async fn read_height_stream(
        &self,
        latest: &watch::Sender<Option<u64>>,
        timeout: Duration,
        attempt: &mut u32,
    ) -> Result<u32> {
        self.ensure_network().await?;
        let policy = self.rpc_schedule.request(METHOD, None);
        // StreamHeightRequest has an empty protobuf message.
        let request = self.rpc_request(SERVICE, METHOD, vec![0; 5]);
        let (mut response, mut permits) = self
            .http
            .open_stream_with_policy(request, &policy, timeout)
            .await?;
        permits.release_capacity();
        let headers = validate_rpc_headers(&response, METHOD)?;
        let mut deadline = time::Instant::now() + timeout;
        let mut pending = Vec::new();
        let mut previous = None;
        let status = if let Some(status) = headers {
            ensure!(status != 0, "Invalid Thru trailers-only stream response");
            status
        } else {
            'stream: loop {
                let chunk = time::timeout_at(deadline, response.chunk())
                    .await
                    .context("Thru height stream became idle")?
                    .map_err(reqwest::Error::without_url)
                    .context("Thru height stream read failed")?
                    .context("Thru height stream closed without trailers")?;
                pending.extend_from_slice(&chunk);
                let mut remaining = pending.as_slice();
                while let Some((flag, frame)) = take_frame(&mut remaining)? {
                    match flag {
                        0 => {
                            // StreamHeightResponse.finalized uses the same wire
                            // tag as GetHeightResponse.finalized.
                            let height = proto::Height::decode(frame)
                                .context("Invalid Thru height update")?
                                .finalized;
                            if height == 0 {
                                continue;
                            }
                            deadline = time::Instant::now() + timeout;
                            permits.completed();
                            if Some(height) != previous {
                                if previous.replace(height).is_some() {
                                    *attempt = 0;
                                }
                                latest.send_replace(Some(height));
                            }
                        }
                        0x80 => {
                            ensure!(
                                remaining.is_empty(),
                                "Unexpected frame after Thru stream trailers"
                            );
                            break 'stream trailer_status(frame)?;
                        }
                        _ => bail!("Unsupported Thru gRPC stream frame flags"),
                    }
                }
                pending.drain(..pending.len() - remaining.len());
            }
        };
        if status == 8 {
            let retry = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok());
            permits
                .backoff(retry_after(retry, *attempt, SystemTime::now()), true)
                .await;
        }
        Ok(status)
    }
}

fn unavailable_method(result: &Result<u32>) -> bool {
    matches!(result, Ok(12))
        || result
            .as_ref()
            .err()
            .and_then(|error| error.downcast_ref::<HttpStatusError>())
            .is_some_and(|status| matches!(status.0.as_u16(), 404 | 405 | 501))
}

fn take_frame<'a>(bytes: &mut &'a [u8]) -> Result<Option<(u8, &'a [u8])>> {
    let Some(header) = bytes.get(..5) else {
        return Ok(None);
    };
    let length = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    ensure!(
        length <= MAX_FRAME_BYTES,
        "Thru height stream frame is oversized"
    );
    let Some(frame) = bytes.get(5..5 + length) else {
        return Ok(None);
    };
    *bytes = &bytes[5 + length..];
    Ok(Some((header[0], frame)))
}
