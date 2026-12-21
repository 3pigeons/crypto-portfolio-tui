# Network calls

[Developer guides](../README.md) · [Architecture](../architecture.md) · [Scheduling](../scheduling.md)

Current endpoint and call-flow reference, **2026-11-27**.

- [Recent native-chain, Ethereum Blockscout, Avalanche Glacier and BSC Binplorer activity: on-demand lists and details](#recent-account-activity)
- [GMX v2 pools on Arbitrum/Avalanche: directories, share batches, Reader NAV and oracle inputs](gmx.md)
- [Avalanche C-Chain: AVAX, Aave v2/v3, Uniswap and bounded log queries](avalanche.md)
- [Arbitrum One: ETH, Aave/Compound/Morpho, L2 guards and call dependencies](arbitrum.md)
- [Thru betanet: gRPC batches, discovery limits and unpriced balances](thru.md)
- [Robinhood Chain: issuer stock tokens, L2 block guards, Morpho and Uniswap](robinhood.md)
- [BNB Smart Chain: BNB, Venus, PancakeSwap v3 and call dependencies](bsc.md)
- [Ethereum activity: public Blockscout, pagination and optional authentication](evm-activity.md)
- [Monad: destinations, call order, MON pricing, Neverland/Curvance and EVM deployments](monad.md)
- [Base: destinations, call order, deployments and shared EVM guards](base.md)
- [Ethereum: destinations, call order, recurring work and measurements](ethereum.md)
- [Solana: destinations, call order, recurring work and batching](solana.md)
- [Hyperliquid Core: destinations, call order, account modes and accounting](hyperliquid.md)
- [Bitcoin mainnet: address summaries, pending net balance and reference price](bitcoin.md)
- [Lighter Core: public accounts, shared prices, held pools and time cadence](lighter.md)

These describe the code as it exists, including waits that could be removed later. Disabled protocols skip their calls. Counts depend on wallets, positions, pagination, provider capabilities and retries. Example URLs are public defaults, not the effective value of a credential-bearing RPC environment variable.

## Collection scope

The per-chain graphs below run only for the active live selection. An excluded chain waits without head polling, a head subscription or portfolio requests. Selecting a wallet restricts the adapter's configured addresses before its discovery graph and balance batches; shared chain-wide directories and guards remain required. Existing requests finish in their original scope, and paused holdings retain their original observation times. Selecting another scope requests an immediate refresh while reusing session readers and shared metadata.

In-app snapshots temporarily run every chain graph for all configured wallets, wait for a validated full batch from each chain under the capture request ID, then restore the selected scope. Completed chains pause head updates until the capture is frozen or cancelled. One-shot CLI collection is always all configured wallets/chains. [Scope ownership and publication](../architecture.md#collection-scope).

## Configured v4 identity hints

Every EVM adapter accepts `chains.<id>.protocols.uniswap_v4_nft_ids`. On cold or incomplete inventory, configured IDs and existing candidates join a shared hash-pinned `ownerOf` round. Only current ownership survives; burned/transferred/invalid-return hints do not count. Exact unique-ID cardinality must equal the canonical manager's `balanceOf` before pool reads can proceed. Complete hints skip inventory HTTP requests. Incomplete hints follow the existing inventory-service path: Ethereum rejects an incomplete batch; the other EVM networks retain an unknown custody claim. This adds no bootstrap log queries or catalog scan. Recurring transfer reconciliation, ownership checks and final canonical revalidation still apply. [Implementation](../../../src/chains/evm/protocols/uniswap_v4/configured.rs).

Candidate `ownerOf` probes allow individual Multicall failures because burned IDs can revert. A failed probe contributes no identity; it cannot revert unrelated readers' shared round. This exception applies only to untrusted discovery probes. Final ownership and financial reads retain their strict validation.

## Shared scheduling

Live workers use the [shared collection timing and progress policy](../scheduling.md#collection-budgets-and-progress). Bootstrap and first collection have no overall deadline. Each chain and wallet scope learns from accepted collection durations; subsequent progress allowances use twice the greater of its slowest successful collection and request timeout. Request activity moves the deadline forward, allowing longer productive refreshes. HTTP attempts and retries stay bounded; known queue/backoff waits extend only the learned work allowance, and a deadline failure retains previous sources and relearns next time. The status panel exposes progress without turning normal queueing into an issue. API response freshness, canonical EVM state and Solana account completeness and slot-bound validation remain separate acceptance checks.

All RPC/API HTTP attempts share a process-wide provider budget by URL origin: an adaptive origin-wide allowance, initially four responses in flight and bounded by a ceiling of 32 (or stricter adapter settings), an initial 100 ms start interval that healthy replies gradually reduce, and a shared cooldown on HTTP 429. Public RPC method/API type selectors start with four concurrent responses and learn their own sending intervals and concurrency from overload and successful replies; adapter labels identify non-JSON calls, without provider quota tables. Related reads use a bounded burst within the learned concurrency window, then wait for interval replenishment. Every member passes shared origin/operation/adapter admission, and cancelled queued members consume no sending time. Wallets, chain workers and API paths on that origin use the same budget; distinct origins remain independent. Existing stricter adapter limits also apply. Queue waits precede the request's network timeout. Permits cover unary body consumption and the opening handshake of a long-lived head subscription. `Retry-After` seconds and HTTP dates are honored without a ten-second cap; retries remain bounded. EVM/Solana RPC-level rate limits and Thru resource exhaustion update the provider cooldown as well. [Admission details](../scheduling.md#endpoint-admission).

Ethereum, Arbitrum, Avalanche, Base, BSC, Monad and Robinhood all collect protocol reads through one `ReadBatch` scope per canonical block. Enabled independent readers share ready Multicall rounds; their dependent requests enter later rounds. Wallet identity hints precede receipt-dependent claims, and registry/session updates merge before shared-leg expansion. Each round retains serial chunking, hash pinning, chain/block guards and final canonical revalidation. Independent protocol readers never create additional parallel Multicall RPC requests. [EVM execution stages](../../../src/chains/evm/protocols/batched.rs).

Task dependency execution, bounded fan-out and endpoint admission are implemented in [src/scheduling/](../../../src/scheduling). Chain adapters declare named task graphs and endpoint policies; RPC parameters, batch construction, state checks and valuation stay in their readers. [Execution and admission contracts](../scheduling.md).

The TUI starts one independent worker per chain. Solana, Ethereum, Arbitrum One, Avalanche C-Chain, Base, Monad, BSC, Robinhood, Hyperliquid, Lighter and Thru betanet load concurrently. Inside each active worker, session bootstrap and the continuous refresh loop run independently. Bootstrap begins on first activation; the loop can poll, retry and handle scope changes while bootstrap remains pending. Required metadata joins remain inside each adapter. EVM engine adapters share one raw registry download per exact URL; each chain retains separate parsing/trust and successful chain-ID checks. Enabled Ethereum Curve/Pendle catalogs start during bootstrap.

```text
TUI Engine starts
    +--> Solana worker
    +--> Ethereum worker
    +--> Base worker
    +--> Monad worker
    +--> BSC worker
    +--> Robinhood worker
    +--> Arbitrum worker
    +--> Avalanche worker
    +--> HyperCore worker
    +--> Lighter worker
    +--> Thru worker

Each worker, on first activation:
    +--> Session bootstrap (independent one-time branch)
    +--> Head -> due refresh -> adapter's required joins -> publish
          ^                                                  |
          +------------ next head update / command ----------+

Bootstrap completion does not gate later polls or recovery.

Workers run independently. Published chain updates feed the shared portfolio.
```

Each worker uses its head to decide whether a refresh is due. Thru receives finalized slots from a subscription and falls back to polling. Lighter uses a local timer. Workers await the current refresh before polling again. Thru's subscription can keep receiving updates during a refresh and retains only the latest slot.

| Chain | Head method | Default polling interval | Default refresh cadence |
| --- | --- | --- | --- |
| Solana | `getSlot` | 1,000 ms | 100 slots |
| Ethereum | `eth_blockNumber` | 5,000 ms | 5 blocks |
| Avalanche C-Chain | `eth_blockNumber` | 2,000 ms | 100 blocks |
| Arbitrum One | `eth_blockNumber` | 2,000 ms | 100 local L2 blocks |
| Base | `eth_blockNumber` | 2,000 ms | 25 blocks |
| Monad | `eth_blockNumber` | 2,000 ms | 100 blocks |
| Thru betanet | gRPC `StreamHeight.finalized`, with `GetHeight` fallback | 2,000 ms (fallback) | 100 slots |
| Robinhood Chain | `eth_blockNumber` | 2,000 ms | 500 local L2 blocks |
| BNB Smart Chain | `eth_blockNumber` | 2,000 ms | 100 blocks |
| Hyperliquid Core | `eth_call` to Core block-number precompile | 1,000 ms | 100 Core blocks |
| Lighter Core | Local UTC seconds; no network head poll | 1,000 ms | 30 seconds |

The next refresh is scheduled from the completed snapshot's cursor where available. Manual refresh requests another head and refresh; it does not invalidate session registries. See [the scheduler](../../../src/tracker/mod.rs) and [configuration defaults](../../../src/config/mod.rs).

The `--once` CLI path iterates chain adapters sequentially. Use the TUI's `Engine::start` path to compare concurrent chain startup times; a combined `--once` duration is not the same measurement. See [CLI startup](../../../src/app/cli.rs).

Monad recurring wallet-event reconciliation uses `eth_queryLogs` on its portfolio RPC, with `eth_getLogs` fallback for unsupported methods. Initial startup has no previous checkpoint and adds no log query. [Monad request flow](monad.md#recurring-log-reconciliation).

## Recurring EVM log reconciliation

Logs update session identities; current quantities still come from the selected block's RPC reads. Ethereum consumes wallet transfer/staking events for receipt and custody discovery. Monad retains its MIP-16 query path and unsupported-method fallback. On Base, Arbitrum, Avalanche, BSC and Robinhood, the only log consumer is Uniswap v4 NFT inventory: each query includes the position manager `address` and one outgoing/incoming `Transfer` wallet-topic filter. Those networks reread ERC-20 balances and lending quantities directly; with v4 disabled, no recurring log query is made.

```text
Validate previous checkpoint
    |
    +-- reorg / backwards cursor / oversized gap -> reset identity discovery
    |
    +-- no event consumer -> current-block quantity reads
    |
    +-- wallet event filters -> eth_getLogs
             +-- success -> validate rows, then quantities
             +-- HTTP 408 -> wait 250 ms -> retry the same filter once
             +-- rate limit -> bounded backoff; retain range mode
             +-- explicit RPC range/parameter limit (HTTP 200 or 400)
             |       -> bounded single-block fallback
             +-- persistent / other failure -> retain previous portfolio batch
```

The transport keeps a typed HTTP status without retaining provider URLs or bodies. RPC -32005 with rate/quota wording retains rate-limit backoff; explicit range rejections are not retried unchanged before narrowing. HTTP 400 responses with a matching JSON-RPC error envelope (up to 64 KiB) are classified by RPC code and cause, including dRPC range/result-limit codes 35/38. Base catch-up uses at most 100 blocks per range. Bare HTTP failures, plan restrictions, unavailable RPC errors and malformed responses do not establish a single-block capability restriction. Failed refreshes do not advance the discovery checkpoint. The final canonical-block and atomic-publication checks remain required.

The `address` filter is part of the [Ethereum execution API](https://ethereum.github.io/execution-apis/api/methods/eth_getLogs/). [dRPC documents](https://drpc.org/docs/ethereum-api/eventlogs/eth_getLogs) contract/topic filtering and query timeouts. Implementations: [standard log filters](../../../src/chains/evm/reconciliation/standard_logs.rs), [RPC retries](../../../src/chains/evm/rpc.rs), [transactional reconciliation](../../../src/chains/evm/reconciliation.rs).

## Counting calls correctly

- An **HTTP request** is one transport request to an RPC or API service.
- A **JSON-RPC operation** is one RPC method invocation. A Solana JSON-RPC array can carry multiple operations in one HTTP request.
- An Ethereum **contract read** is one call inside `Multicall3.aggregate3`. Hundreds of reads can share one RPC operation and one HTTP request.
- Discovery responses identify accounts or positions. Their quantities are not reused for a final on-chain snapshot. The separate Kamino lending/Multiply indexed source on Solana and HyperCore/Lighter latest-state API sources have separate semantics, documented on their chain pages; none claims a common RPC state point.
- Overlapping request durations cannot be summed to obtain startup latency. Distinguish total request time from the sequence of waits that determines when a snapshot can publish.

## Chain call-flow documents

Each chain document lists explicit endpoints, RPC/API methods, an ASCII DAG, branch joins, batching/session reuse, implementation entry points and on-demand activity calls. The links above cover all twelve chains. [GMX](gmx.md) records the shared Arbitrum/Avalanche directory and Reader stages. These describe the current implementation; benchmark history and proposed optimizations are not part of the per-chain flow documents.

## Explicit historical capture

`--snapshot` runs the same fresh adapter collection as `--once`, then writes one local durable observation. As with `--once`, chain adapters are collected sequentially in this CLI path; existing per-chain bootstrap and snapshot safeguards remain in effect. There is no additional snapshot/history HTTP service.

`--historical` reads local files only and starts no chain workers. Toggling to history inside the live TUI keeps its existing live workers running and loads the recent-activity column as described below; saved-history reloads perform filesystem reads every five seconds. Neither mode automatically writes historical points. See [historical storage and controls](../../user/history.md).


Pressing `s` queues an in-app snapshot until all configured chains have data, outstanding reads succeed, and the updates already running at request time have published. Session-only per-chain publication counters identify successful updates, including same-block refreshes; these counters are not serialized. Once eligible, the existing latest bar supplies the exact value and observation timestamp, and its matching sources are written on a background blocking task. The request does not call `head`, refresh adapters, request prices or replay discovery. Existing live workers continue their schedules; new refreshes do not continually extend the original wait. Press `s` again while waiting to cancel. This differs from `--snapshot`, which deliberately performs a fresh collection in a separate process.


## Compact chain status

The realtime header has three content rows and a bottom separator, independent of chain count. The footer reserves one content row for an issue count and short summary, or dim `No issues`. Long summaries truncate to the available width; raw diagnostics never wrap into the main view. The shortcut row shows `i: status` for opening full details.

`i` opens the live status table with per-chain issue counts. It initially selects a chain with an error or notice, preferring the current chain filter among chains with the same issue priority. Opening the panel preserves portfolio filters and selections. Selected-chain reports are grouped by chain, wallet and cause, with a readable title and explanation followed by the original diagnostic text. Application-wide errors appear alongside the selected chain. The count includes original reports and omits the initial waiting message once that chain has a concrete error. Repeated identical text is displayed once within its group. `↑↓` selects a chain and `PgUp/PgDn` scrolls full details.

Both views render the already committed portfolio and scheduler state; neither makes network requests or changes polling cadence. Grouping changes presentation only: source notices, errors, coverage and portfolio values are preserved. In the status panel, `r` deliberately invokes the existing manual-refresh action.

The strip colors indicate refresh health: green current, yellow refreshing, red failed/stale, gray waiting for the first source. Explicit errors take priority over refresh progress; the expected initial-wait entry alone is not a failure. A non-refreshing chain is called stale when its observed head passes the scheduled next refresh by at least one additional configured cadence, inferred from its last balance/source cursor and next-refresh cursor. The UI does not invent a common wall-clock timeout for providers with different polling/refresh intervals. Quote gaps and coverage notices remain visible in the portfolio badge/counts and selected-chain details. The table shows the age of the oldest published source and the remaining blocks, slots, or time until collection is due. Before any snapshot it shows `No data`, even if head observations are current. The selected chain details retain the raw head and common on-chain balance cursor when available. The local schedule for Bitcoin and Lighter uses seconds.


## Recent account activity

Added **2026-11-06**. Activity has its own UI state and replaceable `activity-cache.json` beside the config. It does not change portfolio sources, their refresh schedules, historical snapshot files or USD values. Configurable `activity.transactions_per_wallet` defaults to 10 per chain/wallet and is bounded to 1–500.

At startup the client asks each configured adapter to register an optional `ActivityReader` and retains its wallet identities. Native registrations reuse the live Solana/Thru/HyperCore/Monad adapters; Ethereum, Avalanche and BSC register their own Blockscout, Glacier and Binplorer readers. Provider selection lives with each chain, and registration makes **zero activity network requests**. The common client handles only reader collection, validation and cache persistence. See [source boundaries](../source-layout.md#boundaries). On entering the combined history page from live tracking (`t`), load the local cache on first entry, show its entries, and launch a background refresh. Chain readers run concurrently; wallets within a chain are requested sequentially. Native-chain calls use the same adapter instances and request budgets as the live workers: Solana concurrency/cooldown permits, the Thru endpoint lock, the shared HyperCore request semaphore, and a Monad RPC queue shared with live reads on the same endpoint. An optional separate Monad history RPC has its own queue. Ethereum Blockscout history uses its own shared list/detail queue and does not call portfolio RPCs. Avalanche Glacier history has its own FIFO list/detail queue; BSC Binplorer has its own shared-key request scheduler; Arbitrum, Base and Robinhood have no indexed activity readers. Returning from live tracking to history, or `r` with activity focused, fetches the latest bounded list again. Switching focus with `Tab`/`Shift+Tab`, selecting an older snapshot and resizing make no activity requests. There is no time-window scan, automatic polling, token-account inventory scan, price request or protocol discovery for activity.

| Trigger / order | Destination | Request | Count and result |
| --- | --- | --- | --- |
| Open or refresh · Solana | Effective `chains.solana.rpc_url` | `getSignaturesForAddress(wallet, {limit: N, commitment: configured})` | One request per wallet, before transport retries. Signature, slot, block time if present, execution error and memo. Includes any wallet account reference, without signer filtering. |
| Select + Enter · Solana | Same RPC and scheduler | `getTransaction(signature, {encoding: "jsonParsed", commitment: configured, maxSupportedTransactionVersion: 1})` | One request per selected entry without cached details. Verify returned signature and wallet reference; report fee, signer status, top-level programs, native pre/post change (including rent/fees) and wallet-owned token pre/post changes. Null or malformed results remain unavailable; no invented zero amounts. |
| Open or refresh · Thru bootstrap, if needed | Effective `chains.thru.rpc_url` | gRPC-Web `QueryService/GetChainInfo` | Existing successful session check is reused. Require betanet chain ID 2. |
| After Thru network check | Same endpoint | gRPC-Web `QueryService/ListTransactionsForAccount` with wallet bytes and page size N | One page per wallet. Decoded signatures, execution slot/offset, fee, program and available execution errors. No signer/fee-payer filter. No per-entry transaction or block requests. |
| Thru detail fallback, if ever absent in a list | Same endpoint | gRPC-Web `QueryService/GetTransaction` with signature, full view 4 and finalized minimum consensus 3 | Enter can request missing details. Normal decoded list entries already have them and skip this request. |
| Open/refresh · HyperCore identity, if needed | Effective `chains.hyperliquid.rpc_url` | `eth_chainId` | Reuses the existing successful mainnet-999 check; never reads HyperEVM activity or scans blocks. |
| After Core network check | Effective `chains.hyperliquid.explorer_url`; default `https://rpc.hyperliquid.xyz/explorer` | POST `{"type":"userDetails","user": wallet}` | One recent account-action page per configured wallet, including failed actions and returned incoming references. Provider determines page size; normalize/merge before applying N. No per-entry transaction lookup. |
| Alongside Core action lookup | Effective `chains.hyperliquid.api_url` + `/info` | POST `{"type":"userNonFundingLedgerUpdates","user": wallet}` | One recent ledger page; no `startTime` epoch scan. Current public API accepts the omitted start time and returns recent history. Merge shared hashes with actions; preserve ledger-only transfers/deposits/staking events. Both requests share the live adapter's semaphore. |
| Open/refresh · Monad identity, if needed | `chains.monad.activity.rpc_url`, or effective `chains.monad.rpc_url` by default | `eth_chainId` | Require mainnet 143. The default endpoint shares the live adapter's successful check. A separately configured history endpoint is verified independently; no second token registry is loaded. |
| After Monad network check | Same query-enabled Monad RPC | `eth_queryTransactions` with descending order, `target: hex(N)`, `filter: {from: wallet}`, `fromBlock: finalized`, `toBlock: 0x0` | One sender page initially. Join block number/hash/timestamp and transaction receipt fields in the same request. No explorer, per-transaction, per-receipt or per-block calls. |
| After first Monad page | Same RPC | `eth_queryTransactions` with `filter: {to: wallet}`, descending order and the same initial numeric block anchor | One recipient page initially. When N candidates exist, use their oldest block as the inclusive lower boundary. Merge self-transfers by hash; whole-block page targets may overshoot N. |
| If Monad query budget ends a page early | Same RPC, sequential pages | Continue at `cursorBlock.number - 1`, expecting `cursorBlock.parentHash` | Empty/short pages are not proof of exhaustion. Continue the newest unfinished stream until its remaining blocks cannot affect the newest N, or the lower boundary is reached. Eight pages total and 30 seconds per wallet by default; incomplete searches retain the previous list with an error. |
| Open/refresh · Ethereum only | Effective Blockscout API v2 base | GET `/addresses/{wallet}/transactions?sort=block_number&order=desc` | Normally one page per wallet, including both sender and recipient, timestamps, status and actual fees. The public Ethereum endpoint is the default and needs no key in the live check. Optional `BLOCKSCOUT_API_KEY` selects the universal API for chain 1. |
| If Ethereum activity needs more rows | Same Blockscout base and origin queue | Repeat the wallet GET with returned `next_page_params` | Default 16-page/30-second cap; validate cursors, identities and execution ordering. Empty cursor pages continue. Incomplete searches retain the previous wallet cache. |
| Select + Enter · Ethereum Blockscout | Same API, only when details are absent | GET `/transactions/{hash}` | Normal rows already have details and make zero requests on Enter. Fallback verifies hash and wallet reference. No balance, receipt or block RPCs. |
| Open/refresh · Avalanche C-Chain | Effective `activity.glacier.api_url`, default `https://glacier-api.avax.network` | GET `/v2/chains/43114/addresses/{wallet}/transactions?pageSize=N&sortOrder=desc&filterSpamTokens=false` | No API key. Native transaction metadata plus available wallet-related token/NFT/internal records; N is at most 100 per page, default 10. |
| If Avalanche needs more unique transactions | Same API/path and queue | Repeat with encoded `pageToken=nextPageToken` | Short/empty pages with a cursor continue. Default 16-page/30-second cap per wallet; deduplicate overlapping hashes and retain prior data on incomplete/error results. |
| Enter · Avalanche legacy detail fallback only | Same Glacier API | GET `/v1/chains/43114/transactions/{hash}` | Normal rows already include details and make zero requests. Verify hash, chain 43114 and wallet association. No receipt/block RPCs are added. |
| Open/refresh · BSC | Effective `activity.binplorer.api_url`, default `https://api.binplorer.com` | GET `/getAddressTransactions/{wallet}?limit=N&showZeroValues=true&apiKey=freekey` | One list per wallet, default 10, maximum 100. Timestamps, exact raw BNB values and success flags; block/index/calldata may be absent. No personal API key. |
| Enter · BSC basic row | Same Binplorer endpoint/scheduler | GET `/getTxInfo/{hash}?apiKey=freekey` | One selected-detail lookup. Verify hash, wallet association and available execution data. Completed details are reused across subsequent lists; no per-entry or balance RPC requests. |
| After collection | Local cache only | Atomic JSON replacement on a blocking worker | Per-wallet failures preserve earlier entries and fetch times; other wallets can update. Cache failures do not discard fetched data. |

The adapters use their established transport retries and credential-safe error reporting. Returning to live mode preserves activity state; quitting aborts pending network jobs. On a new list, completed cached details for matching transaction identities are reused, including when a BSC list contains only basic metadata. Details completed while a refresh runs are merged without moving the selected transaction. The cache is bounded to current wallet lists rather than an append-only journal.

Solana history is limited to references to the configured wallet address: a transfer involving only its SPL token account can be missed. Thru lists have no execution timestamp, so rows show slots and avoid N extra `GetBlock` calls. The table sorts newest timestamp first across chains, then chain and wallet for ties. Undated entries follow all dated entries, grouped by chain/wallet and descending slot/block/offset; cross-chain timestamps are not invented. Within the same wallet and timestamp, execution block/offset breaks ties. Provider history availability still bounds old entries.

Official references: [Solana signature listing](https://solana.com/docs/rpc/http/getsignaturesforaddress), [Solana transaction details](https://solana.com/docs/rpc/http/gettransaction), [Thru account-history request](https://thru.org/docs/api-ref/grpc/messages/thru/services/v1/list-transactions-for-account-request/), [Thru decoded transaction](https://thru.org/docs/api-ref/grpc/messages/thru/core/v1/transaction/). Public checks returned 50 Solana signatures and 50 decoded Thru betanet transactions in descending slot order; a selected Solana transaction also loaded successfully. Tests cover HTTP/protobuf requests, failure retention, cache reloads, independent chain concurrency, selected details and terminal rendering.

HyperCore support, added **2026-11-06**, reuses the configured `hyperliquid` wallets; masters, subaccounts and vaults are independent scopes and are not expanded automatically. Its two history requests run together after the shared network check. Signed-action status is the submitted action result, not an order fill result. The acting account is not used as signer proof. API records with zero hashes (for example staking ledger transfers) receive deterministic local `core-event:` IDs, clearly labelled in details, and keep a null block. Unknown action/ledger kinds retain their recorded type and parameters. Matching action/ledger hashes are one row; a ledger update cannot erase a failed signed action. Either source failing retains the prior complete wallet list and its original fetch time.

The Core reader makes no `userFills`, `historicalOrders`, funding-history, token-directory or price requests. This feed is recent actions plus posted ledger activity, not exhaustive trade-execution or funding history. Public validation returned recent `userDetails` transactions and non-funding ledger events, including incoming references and hashless staking events. The Explorer API is less formally documented than Info; its shapes are pinned by fixtures and the URL is configurable. See [Core call order and validation](hyperliquid.md#recent-core-activity) and [fixtures](../../../tests/hypercore_activity.rs).

The activity cache schema remains version 1. Existing numeric slot fields deserialize as known optional execution cursors; missing/new ledger cursors remain null. Missing action notes default to empty. On load, each wallet's previous larger cache is truncated to its configured count; changing the default does not rewrite saved portfolio observations.

Monad support uses its native [MIP-16 query extension](https://github.com/monad-crypto/MIPs/blob/main/MIPs/MIP-16.md). It filters top-level sender/recipient addresses, not log-only token receipts or internal calls. Finalized anchors, cursor parent hashes, returned wallet filters, block relations and receipt fields are validated before publishing a wallet list. Monad fees use the transaction gas limit multiplied by effective gas price; incoming rows identify the sender as the payer. See [Monad activity details](monad.md#recent-wallet-activity).

Blockscout activity is limited to **Ethereum**, using its working keyless public endpoint. The Arbitrum/Base/Robinhood feeds that returned access errors were removed, and their cached rows/errors are omitted. BSC uses its separate Binplorer reader, and Avalanche uses its separate Glacier reader. [Requests and configuration](evm-activity.md). Explorer history remains separate from canonical RPC-verified portfolio quantities.

Avalanche activity now uses the keyless [Ava Labs Glacier reader](avalanche.md#recent-account-activity), independently of Ethereum's Blockscout reader. Its wallet-related token/internal records can include indirect incoming activity; prices and supplied transfer amounts do not become portfolio valuations or inferred net deltas. EIP-1559 gas-price caps are not displayed as paid fees.

BSC activity uses [Binplorer's shared free API](bsc.md#recent-account-activity). List and detail requests share a capacity-one adapter queue and the adaptive HTTP controller, without an advertised-quota table. No timestamp-window scan or cursor paging is attempted; requests above 100 entries fail explicitly for BSC. Newly mined records may appear after indexer lag. The list preserves provider ordering for timestamp ties; Enter enriches the selected row without changing its identity.
