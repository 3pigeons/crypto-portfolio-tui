# Thru betanet network calls

[Network overview](README.md) · Current request flow.

## Endpoints

All calls use gRPC-Web POST requests with Protocol Buffer bodies and `application/grpc-web+proto`. `chains.thru.rpc_url` or its selected `rpc_url_env` overrides the public endpoint.

| HTTP endpoint | Request / use | Timing |
| --- | --- | --- |
| `https://rpc.betanet.thru.org/thru.services.v1.QueryService/GetChainInfo` | Empty request; require betanet chain ID 2 | Once after a successful session check. |
| `https://rpc.betanet.thru.org/thru.services.v1.QueryService/GetHeight` | Empty request; use finalized slot S | One-shot collection, startup and fallback polling. |
| `https://rpc.betanet.thru.org/thru.services.v1.StreamingService/StreamHeight` | Empty request; stream finalized slots | One subscription while the live Thru worker is active. |
| `https://rpc.betanet.thru.org/thru.services.v1.QueryService/ListAccounts` | Paginated Token/DeFi Program ownership and size filters, current-version context | Optional session mint/market discovery; both disabled by default. |
| `https://rpc.betanet.thru.org/thru.services.v1.QueryService/GetBlock` | Slot S, header-only view, finalized minimum consensus | Before and after snapshot account reads. |
| `https://rpc.betanet.thru.org/thru.services.v1.QueryService/BatchGetRawAccounts` | Address items, full view, request-level version_context.slot=S | Wallet balances, market arenas, dependent vaults/books, LP accounts and mint metadata at the same requested slot. |
| `https://rpc.betanet.thru.org/thru.services.v1.QueryService/ListTransactionsForAccount` | Wallet, latest N, decoded transactions | On-demand history only; no startup activity calls. |
| `https://rpc.betanet.thru.org/thru.services.v1.QueryService/GetTransaction` | Selected transaction signature | On-demand details only if not already included. |

There are no external token-registry, explorer REST, Jupiter, DefiLlama or price-API requests. All betanet balances stay unpriced.

## First startup: actual order

```text
Thru worker starts
    |
    v
GetChainInfo -> require chain ID 2
    |
    +---- Load WTHRU/configured mint identities
    |       -> optional ListAccounts pages (off by default)
    |                                             [REG]
    +---- StreamHeight subscription -> latest finalized slot S
          GetHeight until a usable stream height arrives
                |
          WAIT for [REG]
                |
          Resolve bundled/configured protocol identities
          + optional session ListAccounts program catalogs
                |
          GetBlock(S): hash/time
                |
          Derive wallet/mint seed-zero accounts locally
          + configured custom-seed token accounts
          + market/pool identities and canonical programs
                |
          Fill spare capacity in the final existing account
          batch with known mint addresses
                |
          BatchGetRawAccounts at S: shared initial round
          wallets + tokens + markets/pools + program guards
          + prefetched mints; sentinel in every chunk
                |
          Validate wallet token ownership; identify held mints
          Decode current market seats and AMM pool identities
                |
          BatchGetRawAccounts at S: shared dependency round
          vaults + books + LP accounts/mints
          + wallet mint metadata; deduplicate every key
          Skip values AND absences already read at S
                |
          Validate custody and relationships; normalize claims
          CLOB free balances and escrow;
          exact directly held AMM LP shares
                |
          BatchGetRawAccounts at S: only mint identities
          newly revealed by dependencies, when necessary
                |
          Decode mint decimals/symbols; normalize protocol claims
          Move recognized AMM receipts out of Wallet
                |
          GetBlock(S): require unchanged hash/time
                |
          Publish all wallets together, with no USD valuations
```

Bootstrap, the height subscription and the refresh loop run together. Collection awaits the registry before choosing its account inventory. Batch chunks are sequential.

## Live head updates and fallback

The worker uses the latest finalized slot for the next due refresh. Incoming updates coalesce while a snapshot is in flight. A manual refresh also uses the latest streamed slot when available. Each snapshot still reads accounts at its chosen slot and rechecks that slot’s block hash and timestamp before publication.

Until the stream supplies a usable slot, or if it disconnects or stops delivering usable messages, the worker uses `GetHeight` at `poll_interval_ms`. The shared request timeout bounds the stream handshake and how long it can go without a usable message. Reconnects back off exponentially. An endpoint that reports the stream method as unsupported uses polling for the rest of the session. Pausing Thru closes its stream and stops head polling.

## Adaptive RPC admission

All RPC hosts use the shared HTTP controller and per-origin serial operation lane. Overload responses impose a shared cooldown, increase start spacing and reduce transport concurrency; successful responses cautiously recover throughput. HTTP and gRPC retries pass through the same admission path. There is no host-specific quota, method-cost table or remaining-credit estimator. Bootstrap, stream handshakes, fallback polls, wallet reads and activity share this scope, including independently constructed readers for the same origin. Unary calls hold the serial lane through the body read. A stream releases its permits after the response headers so other reads can proceed while it is open. `Thru::rpc_statistics` exposes attempt counts and throttle/backoff counters without URLs or wallet identities.

Budgets are process-local: another application using the same public IP or a provider quota change can still cause rejection. A resource-exhausted response pauses queued calls before retrying the same request; it never triggers batch splitting. Persistent failures remain bounded and retain prior committed state.

## Account batching and dependencies

- Candidate-account batch size defaults to 500, configurable up to 999, plus one canonical Token Program sentinel. The service limit is 1,000 items. All configured count limits remain effective.
- Every chunk explicitly requests version_context.slot=S. An account's returned last-write slot may be older than S; newer versions, inconsistent sequence metadata and invalid response identities fail.
- Mint prefetch fills only spare capacity in the last existing quantity batch. It does not add a chunk merely to preload unused mints. Explicit token accounts can reveal additional mints, which enter the second stage.
- Each required held mint is decoded from the earliest available same-slot response: initial prefetch, the shared dependency round, or final metadata reconciliation. Missing required metadata fails; it does not become a zero balance.
- All wallets share the account inventory; addresses and mints are deduplicated. Current embedded token ownership determines attribution, including explicitly configured custom-seed accounts.
- Token accounts use the current 74-byte typed layout (type 2); mints use 116 bytes (type 1). The canonical Token Program is `taTOKEN7TE2HRGzqz7EjLibc6ieCwuXys5Bhb2-Sq8ZZ_1`; WTHRU is `tafHKrDiuT82jF-aWYs5t1HLIoLiNeduKAfUEm2cNORmd2`. Zeroed closed token allocations have no claim.
- Native metadata retains its 64-byte layout. All eight flag bits are assigned; `0x80` is the native-receipt opt-in, not an unknown-format error.
- The sentinel must exist and validate in every partial-map response. Missing candidate wallet/token accounts are permitted; an empty/truncated success lacking the sentinel is rejected.
- The shared [request packer](../../../src/scheduling/packing.rs) respects both candidate count and a 4 MiB estimated payload budget. Small fixed-layout accounts use small estimates; market/program/book accounts use a conservative initial estimate and later observed byte-size hints. These hints only choose batch boundaries and cannot supply current state.
- The 8 MiB hard response cap remains in force for actual bytes. An oversized combined response is split into smaller same-slot reads; a single oversized account fails. Throttle/unavailable errors retry the same batch and never trigger splitting or concurrent fan-out.
- One snapshot cache retains validated values and confirmed absences. Every completed candidate lookup, including a missing LP account or mint, is attempted only once within that S, except when an oversized response must be split. The cache is recreated for every refresh and scope; previously missing accounts are read again at the next snapshot.
- Wallets, protocol markets and program guards share the initial round. All ready vault/book/LP dependencies and held-wallet mint metadata share the next round. Mint identities revealed by vaults may require a final metadata round. Addresses already read in earlier rounds are reused.
- No account quantities or mutable mint metadata are reused across refreshes. Each refresh rereads them at its own S and checks the block before publication.

## DeFi deployments and accounting

Betanet resets can invalidate saved market and pool identities. Core defaults leave the market lists empty. On 2026-12-13 the canonical CLOB catalog contained Market V1 accounts at the existing CLOB program address. Fixture tests exercise CLOB and AMM accounting and validation.

| Reader | Program | Default market inventory |
| --- | --- | --- |
| Spot CLOB | `taCLOBcFk1PT8JTHQM1LzsyK6HLv1YkSJKZ2ZyIxo8fiTe` | Empty |
| AMM | `taAMMx8gG44RcOyRqNYZ55pDaAJoGS0R8kPYxBN96sO8kD` | Empty |

Current token addresses and account types follow the [official bootstrap registry](https://github.com/Unto-Labs/thru/tree/c8d3a1c612b127630cb8f9281148f813c40aa898/web/packages/programs/src/bootstrap-addresses) and [Token Program layout constants](https://github.com/Unto-Labs/thru/blob/c8d3a1c612b127630cb8f9281148f813c40aa898/web/packages/programs/src/token/constants.ts).
The pre-reset [official SDK source](https://github.com/Unto-Labs/thru/tree/80dd0edf50bbe4d93e053d16d135711790b771fd/web/packages/programs/src) defines the CLOB and AMM layouts and reference accounting. Protocol code lives in [protocols/](../../../src/chains/thru/protocols). Configured lists supply the market inventory; `max_accounts` bounds their union with optional discovered candidates. Optional discovery filters program ownership and supported size classes, paginates at 100 identities, rejects duplicate identities and repeated/oversized cursors, and retains no quantities. Candidate book accounts that do not have a supported market discriminator are skipped; a configured market with an unexpected discriminator fails. Catalog results identify addresses only; final data always comes from S.

- CLOB arenas have a 256-byte market reservation, 64-byte arena header and 64-byte seats. The reader accepts Market V1 tag `0x02` and legacy tag `0x77` at the same offsets. Current embedded seat authority selects the wallet, excluding reserved seatless slot 1. Token vaults must name the canonical CLOB Program as their embedded owner. Free quantities and escrow are separate claims. Arena list pointers terminate at zero, distinct from the instruction allocation sentinel. Resting-order escrow follows validated seat/order/level links, with circular cbook prices and exact lot/tick arithmetic. Both order and level chains must agree; cycles, wrong seat links and claims exceeding vault balances fail. An expired but unremoved order still owns escrow. [Current CLOB SDK](https://github.com/Unto-Labs/thru/blob/main/web/packages/programs/src/clob/index.ts)
- The current AMM SDK wraps the 203-byte pool metadata in a one-byte pool-v1 tag. The reader accepts both the 204-byte tagged account and the earlier bare metadata. It checks the initialized flag and deterministic sorted-mint/fee pool derivation for both. Vault authority/mints and LP mint authority are checked. Canonical seed-zero LP accounts and configured custom-seed accounts are attributed by current embedded owner and deduplicated. Exact LP share amounts move out of Wallet. Pool reserves in details are totals, not the wallet's redemption amounts: the locked-liquidity redemption convention has not been verified, so the reader does not calculate underlying claims. Farm custody is outside coverage. [Official AMM SDK](https://www.npmjs.com/package/@thru/programs/v/0.5.4)

All readers preserve token acceptance/ignore rules. Unknown token denominations stay unverified; no synthetic USD values are assigned. Bundled/configured inventory coverage is partial and appears in the status panel's coverage details rather than recurring issue counts. Required quantity/layout/ownership failures reject the complete chain batch and preserve prior sources, including freshness. Missing discovered accounts are failures; explicitly deleted resources have no current claims.

## Flow implementation map

Dependency execution and endpoint admission use [shared scheduling](../scheduling.md). The tasks below declare chain-specific work and state validation.

| Stage | Implementation | Dependencies |
| --- | --- | --- |
| Adapter/head | [mod.rs](../../../src/chains/thru/mod.rs) | Session network check, finalized height and independent worker scheduling. |
| Height subscription | [stream.rs](../../../src/chains/thru/stream.rs) | Validated finalized updates, idle detection and reconnects. [Thru StreamingService](https://thru.org/docs/api-ref/grpc/services/streaming-service/) |
| Identity bootstrap | [bootstrap.rs](../../../src/chains/thru/bootstrap.rs) | WTHRU/configured mints plus optional paginated catalog. Mint catalog outcomes/notices and successful protocol identities are session-cached. |
| Derived addresses | [addresses.rs](../../../src/chains/thru/addresses.rs) | Local checksummed addresses and seed-zero token-account derivation; no RPC. |
| Snapshot stages | `refresh_snapshot` in [refresh.rs](../../../src/chains/thru/refresh.rs) | Protocol identities -> header -> shared wallet/market round -> shared dependencies/metadata -> newly required metadata -> final header -> publication. |
| Account batches | `Snapshot::load` / `read_account_batch` in [accounts.rs](../../../src/chains/thru/accounts.rs) | Slot-scoped value/absence cache, count/byte packing, oversized-response splitting, sentinel and validation. |
| Transport/schema | [rpc.rs](../../../src/chains/thru/rpc.rs), [proto.rs](../../../src/chains/thru/proto.rs) | Serialized gRPC-Web requests, framing and status validation. |

## Subsequent refreshes and failures

Reuse the successful network check, session mint identities and successful protocol identities. Follow finalized height. When a refresh is due, repeat both block checks and the required account stages. The default cadence is 100 slots, with 2-second polling while the stream is unavailable. `discover_mints` is off; enabling it adds startup ListAccounts pages. New mints/markets after a successful session catalog require explicit configuration or a restart. Protocol account catalogs are also off by default; their failure falls back to configured markets with an explicit incomplete-discovery notice and retries next collection. Default quantity reads need neither listing nor history calls.

HTTP retries, including interrupted binary body transfers, use the shared bounded transport policy and adaptive per-attempt admission. The adapter supplies the 8 MiB limit; shared HTTP checks both declared length and streamed bytes without retrying oversized replies. Admission stays held through protocol decoding, and only a validated gRPC/protobuf response completes the read. gRPC resource-exhausted/unavailable errors retry at most three logical attempts. Resource exhaustion adds a shared cooldown honoring `Retry-After` seconds or HTTP dates, with one/two-second fallback waits; unavailable responses wait one/two seconds before retrying. Framing/status, chain, account identity/layout/context or block-hash failures retain the preceding complete snapshot. USD fields remain absent for every betanet holding.

## Recent account activity

```text
Open history / refresh activity
  -> reuse network check
  -> ListTransactionsForAccount(wallet, N, decoded view)
  -> normalize latest N and cache
Enter -> use included details, otherwise GetTransaction(signature)
```

Activity uses the same serial operation lane and adaptive controller as portfolio reads and adds no startup requests. [Implementation](../../../src/chains/thru/activity.rs).
