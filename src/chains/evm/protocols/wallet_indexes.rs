//! Public wallet indexes discover identities, never quantities or prices.
use super::{address, convex::BOOSTER};
use crate::chains::evm::{
    Evm,
    rpc::{Block, quantity},
};
use crate::scheduling::Endpoint;
use alloy_primitives::{Address, B256, U256, keccak256};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
#[cfg(test)]
use std::time::Duration;
use std::{
    collections::BTreeSet,
    str::FromStr,
    sync::atomic::{AtomicUsize, Ordering},
};

pub(super) const STAKED: &str = "Staked(address,uint256)";
const DEPOSIT: &str = "Deposit(address,uint256)";
const CONVEX_DEPOSIT: &str = "Deposited(address,uint256,uint256)";
const PAGE_SIZE: usize = 1000;
const MAX_REQUESTS: usize = 25;
const MAX_BLOCKS_PER_RANGE: u64 = 16_000_000;

#[derive(Default)]
pub(super) struct WalletIndex {
    pub tokens: BTreeSet<String>,
    pub tokens_complete: bool,
    pub staking_contracts: BTreeSet<String>,
    pub staked_contracts: BTreeSet<String>,
    pub convex_pids: BTreeSet<usize>,
    pub notices: Vec<String>,
}

fn event_rows(value: &Value) -> Result<&[Value]> {
    let rows = value["result"].as_array();
    if value["status"] == "1" {
        return rows
            .map(Vec::as_slice)
            .context("Missing indexed wallet events");
    }
    let message = value["message"].as_str().unwrap_or_default();
    // Etherscan-compatible indexes use status 0 for explicit empty results too.
    if value["status"] == "0"
        && ["No records found", "No logs found"]
            .iter()
            .any(|empty| message.trim().eq_ignore_ascii_case(empty))
        && rows.is_some_and(Vec::is_empty)
    {
        return Ok(&[]);
    }
    // Report a useful cause without echoing arbitrary provider payloads/URLs.
    let message = message.to_ascii_lowercase();
    let result = value["result"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if message.contains("timeout") || result.contains("timeout") {
        anyhow::bail!("Wallet event index timed out; requested block range may be too large");
    }
    if message.contains("rate limit") || result.contains("rate limit") {
        anyhow::bail!("Wallet event index rate limited the request");
    }
    anyhow::bail!("Wallet event index reported failure")
}

fn event_block_ranges(last: u64, address_filtered: bool) -> Result<Vec<(u64, u64)>> {
    // The canonical Booster query already has a selective contract-address index.
    if address_filtered {
        return Ok(vec![(0, last)]);
    }
    let blocks = last.checked_add(1).context("Wallet event range overflow")?;
    let count = blocks.div_ceil(MAX_BLOCKS_PER_RANGE);
    ensure!(
        count <= MAX_REQUESTS as u64,
        "Wallet event range exceeds request limit"
    );
    let span = blocks.div_ceil(count);
    let mut ranges = Vec::new();
    let mut from = 0;
    loop {
        let to = (from + span - 1).min(last);
        ranges.push((from, to));
        if to == last {
            return Ok(ranges);
        }
        from = to + 1;
    }
}

fn event_key(row: &Value) -> Result<(B256, u64)> {
    let hash = B256::from_str(
        row["blockHash"]
            .as_str()
            .context("Missing indexed event hash")?,
    )?;
    // Routescan encodes some historical zero log indices as bare "0x".
    // Normalize that provider convention here; RPC quantity parsing stays strict.
    let index = if row["logIndex"] == "0x" {
        0
    } else {
        quantity(&row["logIndex"])?
    };
    Ok((hash, index))
}

fn collect_events(
    rows: &[Value],
    signature: &str,
    owner: Address,
    block: &Block,
    output: &mut WalletIndex,
) -> Result<()> {
    let expected = keccak256(signature);
    for row in rows {
        let at = U256::from_str(
            row["blockNumber"]
                .as_str()
                .context("Missing indexed event block")?,
        )?;
        ensure!(
            at <= U256::from(block.number),
            "Indexed event is after snapshot block"
        );
        if at == U256::from(block.number) {
            ensure!(
                B256::from_str(
                    row["blockHash"]
                        .as_str()
                        .context("Missing indexed event hash")?
                )? == block.hash,
                "Indexed event block hash mismatch"
            );
        }
        ensure!(row["removed"] != true, "Removed indexed wallet event");
        let topics = row["topics"]
            .as_array()
            .context("Missing indexed event topics")?;
        ensure!(topics.len() >= 2, "Missing indexed event owner");
        ensure!(
            B256::from_str(
                topics[0]
                    .as_str()
                    .context("Missing indexed event signature")?
            )? == expected,
            "Wrong indexed event signature"
        );
        ensure!(
            B256::from_str(topics[1].as_str().context("Missing indexed event owner")?)?
                == owner.into_word(),
            "Indexed event belongs to another wallet"
        );
        let contract = Address::from_str(
            row["address"]
                .as_str()
                .context("Missing indexed event contract")?,
        )?;
        ensure!(contract != Address::ZERO, "Zero indexed event contract");
        if signature == CONVEX_DEPOSIT {
            ensure!(
                address(contract) == BOOSTER && topics.len() == 3,
                "Invalid Convex deposit event"
            );
            let pid = U256::from_str(topics[2].as_str().context("Missing Convex pool ID")?)?;
            ensure!(pid < U256::from(5000), "Convex pool ID exceeds limit");
            output.convex_pids.insert(pid.to::<usize>());
        } else {
            if signature == STAKED {
                output.staked_contracts.insert(address(contract));
            }
            output.staking_contracts.insert(address(contract));
        }
    }
    Ok(())
}

impl Evm {
    pub(in crate::chains::evm) fn wallet_event_endpoint() -> Endpoint {
        Endpoint::with_lanes(5, ["events"])
    }

    pub(in crate::chains::evm) fn receipt_is_candidate(
        &self,
        discovery: &crate::chains::evm::reconciliation::SessionDiscovery,
        wallet: usize,
        contract: &str,
    ) -> bool {
        // Other EVM chains use batched canonical receipt checks. They do not
        // depend on Ethereum-only token/staking indexers for coverage.
        if self.network != crate::chains::evm::network::Network::Ethereum {
            return true;
        }
        // A receipt newly added to an on-chain directory can predate the
        // inventory's transfer checkpoint. Check new directory entries once.
        (!discovery.tracked_contracts.is_empty() && !discovery.tracked_contracts.contains(contract))
            || discovery
                .wallet_tokens
                .get(wallet)
                .is_some_and(|tokens| tokens.contains(contract))
            || self
                .config
                .tokens
                .extra
                .iter()
                .any(|token| token.eq_ignore_ascii_case(contract))
            || self
                .filter
                .include
                .iter()
                .any(|token| token.eq_ignore_ascii_case(contract))
            || self
                .filter
                .allow
                .iter()
                .any(|token| token.eq_ignore_ascii_case(contract))
    }

    pub(super) async fn bootstrap_wallet_indexes(&self, block: &Block) -> Vec<WalletIndex> {
        if self.network != crate::chains::evm::network::Network::Ethereum {
            return self
                .config
                .wallets
                .iter()
                .map(|_| WalletIndex::default())
                .collect();
        }
        let enabled = self.config.protocols.curve
            || self.config.protocols.convex
            || self.config.protocols.pendle
            || self.config.protocols.aave
            || self.config.protocols.spark
            || self.config.protocols.maple
            || self.config.protocols.fluid;
        if !enabled {
            return Vec::new();
        }
        let requests: Vec<_> = self
            .config
            .wallets
            .iter()
            .map(|wallet| {
                let owner = wallet.address.clone();
                async move { self.bootstrap_wallet_index(&owner, block).await }
            })
            .collect();
        // Bootstrap wallets in order; their independent event ranges overlap
        // through the same paced endpoint queue.
        crate::scheduling::ordered(1, requests).await
    }

    async fn bootstrap_wallet_index(&self, owner: &str, block: &Block) -> WalletIndex {
        let inventory = self.bootstrap_wallet_inventory(owner);
        let event_history = async {
            let mut result = WalletIndex::default();
            let user = Address::from_str(owner)?;
            let mut requests = Vec::new();
            for signature in [STAKED, DEPOSIT, CONVEX_DEPOSIT] {
                let enabled = match signature {
                    DEPOSIT => self.config.protocols.curve,
                    STAKED => self.config.protocols.curve || self.config.protocols.convex,
                    _ => self.config.protocols.convex,
                };
                if enabled {
                    requests.push(self.bootstrap_wallet_events(user, signature, block));
                }
            }
            for (signature, rows) in
                crate::scheduling::ordered(requests.len().max(1), requests).await
            {
                match rows.and_then(|rows| collect_events(&rows, signature, user, block, &mut result)) {
                    Ok(()) => {}
                    Err(error) => result.notices.push(format!("Wallet staking discovery incomplete for {owner}: {signature} history unavailable or inconsistent ({error:#}); no catalog-wide balance scan was performed")),
                }
            }
            Ok::<_, anyhow::Error>(result)
        };
        let (tokens, events) = crate::scheduling::settle(
            ("wallet inventory", inventory),
            ("wallet events", event_history),
        )
        .await;
        let mut output = events.unwrap_or_default();
        match tokens {
            Ok(tokens) => {
                output.tokens = tokens;
                output.tokens_complete = true;
            },
            Err(error) => output.notices.push(format!("Wallet receipt discovery incomplete for {owner}: token inventory unavailable or inconsistent ({error:#}); no catalog-wide balance scan was performed")),
        }
        output
    }

    async fn bootstrap_wallet_events(
        &self,
        owner: Address,
        signature: &'static str,
        block: &Block,
    ) -> (&'static str, Result<Vec<Value>>) {
        let result = async {
            let ranges = event_block_ranges(block.number, signature == CONVEX_DEPOSIT)?;
            let remaining = AtomicUsize::new(MAX_REQUESTS);
            // Ranges are independent; only pagination depends on a prior response.
            let batches = crate::scheduling::try_ordered(
                2,
                ranges
                    .into_iter()
                    .map(|range| self.wallet_event_range(owner, signature, range, &remaining)),
            )
            .await?;
            let mut rows = Vec::new();
            let mut seen = BTreeSet::new();
            for batch in batches {
                for row in batch {
                    ensure!(seen.insert(event_key(&row)?), "Repeated wallet event page");
                    rows.push(row);
                }
            }
            Ok(rows)
        }
        .await;
        (signature, result)
    }

    async fn wallet_event_range(
        &self,
        owner: Address,
        signature: &'static str,
        (from, to): (u64, u64),
        remaining: &AtomicUsize,
    ) -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        let mut seen = BTreeSet::new();
        let mut page = 1;
        let queue = self.http.provider_policy(
            &self.config.protocols.routescan_api_url,
            "routescan",
            Self::wallet_event_endpoint,
        )?;
        loop {
            // One request cap covers all concurrent ranges and their pages.
            ensure!(
                remaining
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| left
                        .checked_sub(1))
                    .is_ok(),
                "Wallet event index exceeds total range/page request limit"
            );
            let mut request = self
                .http
                .client
                .get(&self.config.protocols.routescan_api_url)
                .query(&[
                    ("module", "logs".into()),
                    ("action", "getLogs".into()),
                    ("fromBlock", from.to_string()),
                    ("toBlock", to.to_string()),
                    ("topic0", format!("{:#x}", keccak256(signature))),
                    ("topic1", format!("{:#x}", owner.into_word())),
                    ("topic0_1_opr", "and".into()),
                    ("page", page.to_string()),
                    ("offset", PAGE_SIZE.to_string()),
                ]);
            if signature == CONVEX_DEPOSIT {
                request = request.query(&[("address", BOOSTER)]);
            }
            let value = {
                let policy = queue.request("wallet events", Some("events"));
                self.http.json_with_policy(request, Some(&policy)).await?
            };
            let batch = event_rows(&value)?;
            ensure!(batch.len() <= PAGE_SIZE, "Oversized wallet event page");
            for row in batch {
                let at = quantity(&row["blockNumber"])?;
                ensure!(
                    (from..=to).contains(&at),
                    "Indexed event is outside the requested block range"
                );
                ensure!(seen.insert(event_key(row)?), "Repeated wallet event page");
            }
            rows.extend(batch.iter().cloned());
            if batch.len() < PAGE_SIZE {
                return Ok(rows);
            }
            page += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const OWNER: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const CONTRACT: &str = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    fn block() -> Block {
        Block {
            number: 300,
            hash: B256::repeat_byte(3),
            timestamp: 1,
        }
    }
    fn log(signature: &str) -> Value {
        json!({"address":CONTRACT,"blockNumber":"0x12c","blockHash":format!("{:#x}",block().hash),"logIndex":"0x0","topics":[format!("{:#x}",keccak256(signature)),format!("{:#x}",Address::from_str(OWNER).unwrap().into_word())]})
    }
    #[test]
    fn wallet_events_require_the_requested_owner_signature_and_block() {
        let owner = Address::from_str(OWNER).unwrap();
        let input = log(STAKED);
        let mut output = WalletIndex::default();
        collect_events(
            std::slice::from_ref(&input),
            STAKED,
            owner,
            &block(),
            &mut output,
        )
        .unwrap();
        assert!(output.staked_contracts.contains(CONTRACT));
        for (field, value) in [
            ("blockNumber", json!("0x12d")),
            ("blockHash", json!(format!("{:#x}", B256::ZERO))),
            ("removed", json!(true)),
            (
                "topics",
                json!([
                    format!("{:#x}", keccak256(STAKED)),
                    format!("{:#x}", Address::ZERO.into_word())
                ]),
            ),
        ] {
            let mut invalid = input.clone();
            invalid[field] = value;
            assert!(
                collect_events(
                    &[invalid],
                    STAKED,
                    owner,
                    &block(),
                    &mut WalletIndex::default()
                )
                .is_err(),
                "{field}"
            );
        }
        assert!(
            collect_events(
                &[input],
                DEPOSIT,
                owner,
                &block(),
                &mut WalletIndex::default()
            )
            .is_err()
        );
    }
    #[test]
    fn indexed_convex_deposit_ids_require_the_canonical_booster() {
        let mut input = log(CONVEX_DEPOSIT);
        input["address"] = json!(BOOSTER);
        input["topics"]
            .as_array_mut()
            .unwrap()
            .push(json!(format!("0x{:064x}", 9)));
        let mut output = WalletIndex::default();
        let owner = Address::from_str(OWNER).unwrap();
        collect_events(
            &[input.clone()],
            CONVEX_DEPOSIT,
            owner,
            &block(),
            &mut output,
        )
        .unwrap();
        assert_eq!(output.convex_pids, [9].into_iter().collect());
        input["address"] = json!(CONTRACT);
        assert!(
            collect_events(
                &[input],
                CONVEX_DEPOSIT,
                owner,
                &block(),
                &mut WalletIndex::default()
            )
            .is_err()
        );
    }
    #[test]
    fn routescan_historical_zero_indices_are_normalized_without_accepting_invalid_hex() {
        let mut input = log(DEPOSIT);
        input["logIndex"] = json!("0x");
        assert_eq!(event_key(&input).unwrap().1, 0);
        input["logIndex"] = json!("0xGG");
        assert!(event_key(&input).is_err());
        input["logIndex"] = json!(0);
        assert!(event_key(&input).is_err());
    }

    #[test]
    fn failed_event_queries_are_not_empty_wallets() {
        for value in [
            json!({"status":"0","message":"NOTOK","result":"Rate limit exceeded"}),
            json!({"status":"0","message":"NOTOK","result":[]}),
            json!({"status":"0","message":"No logs found","result":null}),
            json!({"status":"0","message":"No logs found","result":[log(STAKED)]}),
            json!({"status":"0","message":"No logs found","result":"unavailable"}),
            json!({"status":"1","result":null}),
        ] {
            assert!(event_rows(&value).is_err(), "{value}");
        }
        assert!(
            event_rows(&json!({"status":"1","result":[]}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn explicit_no_logs_responses_are_successful_empty_histories() {
        for message in ["No logs found", "No records found"] {
            assert!(
                event_rows(&json!({"status":"0","message":message,"result":[]}))
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn provider_failures_report_safe_causes_without_echoing_payloads() {
        for (message, result, expected) in [
            (
                "Timeout reached, please use a narrower block range",
                Value::Null,
                "timed out",
            ),
            (
                "NOTOK",
                json!("Max rate limit reached at https://provider.example/SECRET"),
                "rate limited",
            ),
            (
                "Access denied at https://provider.example/SECRET",
                Value::Null,
                "reported failure",
            ),
        ] {
            let error = event_rows(&json!({"status":"0","message":message,"result":result}))
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains("SECRET"));
            assert!(!error.contains("https://"));
        }
    }

    #[test]
    fn history_ranges_cover_every_block_once_and_keep_address_filtered_queries_whole() {
        for last in [0, 300, 15_999_999, 16_000_000, 26_000_000, 50_000_000] {
            let ranges = event_block_ranges(last, false).unwrap();
            assert_eq!(ranges.first().unwrap().0, 0);
            assert_eq!(ranges.last().unwrap().1, last);
            for &(from, to) in &ranges {
                assert!(from <= to && to - from < MAX_BLOCKS_PER_RANGE);
            }
            for pair in ranges.windows(2) {
                assert_eq!(pair[0].1 + 1, pair[1].0);
            }
            assert_eq!(event_block_ranges(last, true).unwrap(), [(0, last)]);
        }
        assert!(event_block_ranges(u64::MAX, false).is_err());
        assert!(event_block_ranges(MAX_BLOCKS_PER_RANGE * 26, false).is_err());
    }

    fn indexed_adapter(url: &str) -> Evm {
        let config = toml::from_str(&format!(
            "rpc_url='{}'\nwallets=[{{label='Test',address='{OWNER}'}}]\n[protocols]\nroutescan_api_url='{}'",
            url, url
        )).unwrap();
        Evm::new(config, Default::default()).unwrap()
    }

    #[tokio::test]
    async fn independent_history_ranges_overlap_before_any_response_finishes() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
            sync::Barrier,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let adapter = indexed_adapter(&format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move {
            let barrier = std::sync::Arc::new(Barrier::new(4));
            let mut handlers = tokio::task::JoinSet::new();
            for index in 0..5 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let barrier = barrier.clone();
                handlers.spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0; 1024];
                    while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                        let count = stream.read(&mut buffer).await.unwrap();
                        assert!(count > 0 && request.len() < 16_384);
                        request.extend_from_slice(&buffer[..count]);
                    }
                    // Independent event ranges overlap up to the shared
                    // transport's four-request capacity. The fifth queues.
                    if index < 4 {
                        barrier.wait().await;
                    }
                    let body = r#"{"status":"1","result":[]}"#;
                    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    stream.write_all(response.as_bytes()).await.unwrap();
                });
            }
            while let Some(result) = handlers.join_next().await {
                result.unwrap();
            }
        });
        let mut block = block();
        block.number = 26_000_000;
        let owner = Address::from_str(OWNER).unwrap();
        let work = async {
            let (staked, deposit, convex) = tokio::join!(
                adapter.bootstrap_wallet_events(owner, STAKED, &block),
                adapter.bootstrap_wallet_events(owner, DEPOSIT, &block),
                adapter.bootstrap_wallet_events(owner, CONVEX_DEPOSIT, &block),
            );
            for (_, result) in [staked, deposit, convex] {
                assert!(result.unwrap().is_empty());
            }
            server.await.unwrap()
        };
        tokio::time::timeout(Duration::from_secs(6), work)
            .await
            .expect("Independent ranges must start before earlier responses finish");
    }

    #[tokio::test]
    async fn concurrent_ranges_share_one_request_budget() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"status":"1","result":[]})),
            )
            .mount(&server)
            .await;
        let adapter = indexed_adapter(&server.uri());
        let remaining = AtomicUsize::new(1);
        let owner = Address::from_str(OWNER).unwrap();
        let (first, second) = tokio::join!(
            adapter.wallet_event_range(owner, STAKED, (0, 100), &remaining),
            adapter.wallet_event_range(owner, STAKED, (101, 200), &remaining),
        );
        assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
        let error = first.err().or_else(|| second.err()).unwrap();
        assert!(error.to_string().contains("total range/page request limit"));
        assert_eq!(remaining.load(Ordering::Relaxed), 0);
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn history_pages_remain_ordered_within_each_range_and_keep_all_events() {
        use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};
        for paginated in [false, true] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(move |request: &Request| {
                    let params: std::collections::BTreeMap<_, _> =
                        request.url.query_pairs().collect();
                    if params["fromBlock"] == "0" && params["page"] == "1" {
                        let count = if paginated { PAGE_SIZE } else { 1 };
                        let events: Vec<_> = (0..count)
                            .map(|index| {
                                let mut event = log(STAKED);
                                event["logIndex"] = json!(format!("0x{index:x}"));
                                event
                            })
                            .collect();
                        ResponseTemplate::new(200)
                            .set_body_json(json!({"status":"1","result":events}))
                    } else {
                        ResponseTemplate::new(200).set_body_json(
                            json!({"status":"0","message":"No logs found","result":[]}),
                        )
                    }
                })
                .mount(&server)
                .await;
            let adapter = indexed_adapter(&server.uri());
            let mut block = block();
            block.number = 26_000_000;
            let (_, result) = adapter
                .bootstrap_wallet_events(Address::from_str(OWNER).unwrap(), STAKED, &block)
                .await;
            let events = result.unwrap();
            assert_eq!(events.len(), if paginated { PAGE_SIZE } else { 1 });
            let mut output = WalletIndex::default();
            collect_events(
                &events,
                STAKED,
                Address::from_str(OWNER).unwrap(),
                &block,
                &mut output,
            )
            .unwrap();
            assert!(output.staked_contracts.contains(CONTRACT));
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), if paginated { 3 } else { 2 });
            let ranges = event_block_ranges(block.number, false).unwrap();
            for range in ranges {
                let pages: Vec<_> = requests
                    .iter()
                    .filter_map(|request| {
                        let params: std::collections::BTreeMap<_, _> =
                            request.url.query_pairs().collect();
                        if params["fromBlock"] != range.0.to_string() {
                            return None;
                        }
                        assert_eq!(params["toBlock"], range.1.to_string());
                        Some(params["page"].to_string())
                    })
                    .collect();
                let expected = if paginated && range.0 == 0 {
                    vec!["1", "2"]
                } else {
                    vec!["1"]
                };
                assert_eq!(pages, expected);
            }
        }
    }

    #[tokio::test]
    async fn incomplete_or_wrong_range_history_never_returns_a_complete_result() {
        use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};
        for timeout in [false, true] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(move |request: &Request| {
                    let params: std::collections::BTreeMap<_, _> = request.url.query_pairs().collect();
                    if timeout && params["fromBlock"] != "0" {
                        return ResponseTemplate::new(200).set_body_json(json!({"status":"0","message":"Timeout reached, please use a narrower block range","result":null}));
                    }
                    ResponseTemplate::new(200).set_body_json(json!({"status":"1","result":[log(STAKED)]}))
                })
                .mount(&server)
                .await;
            let mut block = block();
            block.number = 26_000_000;
            let (_, result) = indexed_adapter(&server.uri())
                .bootstrap_wallet_events(Address::from_str(OWNER).unwrap(), STAKED, &block)
                .await;
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains(if timeout {
                    "timed out"
                } else {
                    "outside the requested block range"
                }),
                "{error}"
            );
            assert_eq!(server.received_requests().await.unwrap().len(), 2);
        }
    }
}
