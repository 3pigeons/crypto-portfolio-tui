# Request scheduling

[Developer guides](README.md) · [Architecture](architecture.md) · [Network flows](network/README.md)

The shared implementation is [src/scheduling/](../../src/scheduling). Adapters describe dependencies, endpoint limits and the RPC/API work performed by each task. The scheduler does not construct RPC parameters, interpret protocol data or publish portfolio sources.

## Dependency execution

[Dag](../../src/scheduling/dag.rs) runs scoped, named tasks with typed output handles. A root task has no dependencies. `after` receives one node or a tuple of nodes; its closure receives their completed values as `Arc<T>`. Dependencies must belong to the same graph and refer to earlier nodes. Validation happens before any task is polled.

```rust
let mut dag = Dag::new();
let wallets = dag.task("wallet accounts", read_wallets());
let prices = dag.task("asset prices", read_prices());
let pools = dag.after("held pools", wallets.clone(), |wallets| async move {
    read_held_pools(&wallets).await
});
dag.run().await?;
let (wallets, prices, pools) = (wallets.take()?, prices.take()?, pools.take()?);
```

```text
wallet accounts -> held pools ---+
                                +-> completed graph -> normalize/publish
asset prices -------------------+
```

A task starts as soon as its own dependencies finish; unrelated slow roots do not create a barrier. Results do not need `Clone`. Consumers share immutable results while the graph runs; `take` recovers an owned terminal result after consumers finish. Task names add error context. Futures borrow their adapter/session scope; execution does not spawn detached tasks or require static account state.

An error stops the graph and drops outstanding futures. Dependent tasks do not start, and request permits are released on cancellation. Dropping or timing out the graph has the same cancellation behavior. Publication remains the caller's responsibility and occurs only after the required graph succeeds and the adapter's validation completes.

[Parallel helpers](../../src/scheduling/parallel.rs) declare small graphs without explicit intermediate nodes:

- `parallel`, `parallel3`, `parallel4`: fail on a branch error and cancel outstanding branches.
- `settle`, `settle3`, `settle4`: wait for every branch and preserve their output values, including branches returning nonfatal `Result` values. Used where bootstrap/optional-source failures must be handled by the caller.

[Fan-out helpers](../../src/scheduling/fanout.rs) run variable-size request sets under an explicit concurrency limit:

- `ordered`: collect every output in input order, including error values.
- `unordered`: collect every output in completion order; responses must carry their own identities.
- `try_ordered`: stop on an error and preserve input ordering on success.

Empty request sets make no requests. Every helper refills available execution slots after any completion; preserving result order does not delay queued work. A later error in `try_ordered` cancels earlier stalled members immediately. Fan-out limits bound queued jobs; endpoint budgets independently bound actual in-flight transport work.

## Scoped read batching

[ReadBatch](../../src/scheduling/batch.rs) combines reads submitted by ready branches of one operation. The caller supplies the transport and its input/output types. The scheduling layer does not construct RPC requests or decode protocol responses.

```text
poll ready branches -> collect their submitted reads
                              |
                   concatenate -> execute -> route reply slices
                                                |
                                     resume reader branches
                                                |
                                  collect the next ready reads
```

`read` is called only from the future passed to `run`. The driver polls ready branches before dispatch, without a batching timer or detached tasks. A pending API branch does not stop other branches' ready reads. The driver awaits one combined transport operation at a time; the transport owns chunk limits and executes those chunks serially. Ordered reply slices preserve each reader's inputs. Empty inputs produce no transport calls. Reader errors, transport errors and incomplete result arrays fail the scope; dropping it cancels its outstanding work.

All seven EVM chains use [batched.rs](../../src/chains/evm/protocols/batched.rs), with independent branches in [readers.rs](../../src/chains/evm/protocols/readers.rs) and dependent receipt readers in [claims.rs](../../src/chains/evm/protocols/claims.rs). A scoped EVM reader clone submits calls to `ReadBatch`; the original engine executes each combined request through the canonical Multicall path. The adapter checks that every submitted read uses the scope's block number and hash. Each protocol retains its decoding and ownership/deployment checks. Token identities merge deterministically at the join. Independent GMX and v4 branches replace only their own session fields, preserving one another's caches. Ethereum Aave/Spark waits for indexed receipt hints; other chains use direct receipt checks and start Aave alongside the other independent readers. Vault, Curve and Convex claims follow resolved identity candidates; shared-leg expansion and Pendle retain their dependent ordering. Final publication still requires the canonical-header check.

## Endpoint admission

[Endpoint](../../src/scheduling/budget.rs) owns a shared concurrency semaphore, optional exclusive operation lanes, adaptive start spacing, cooldowns and attempt counters. Clones share the same state. A lane can also serialize an entire logical operation, separately from transport admission.

```text
ready DAG task
    |
    +-> optional exclusive operation lane
    |
    +-> acquire endpoint capacity
    +-> check shared cooldown and learned start schedule
           |
           +-> delayed: release capacity -> wait -> recheck
           |
           +-> admitted: record attempt -> send request -> consume response
                                                      |
                                                      +-> release capacity
```

Pacing and cooldown waits do not hold a concurrency permit. Changes to rate, capacity or cooldown wake queued admissions to recheck every applicable budget. Changing the interval preserves outstanding request debt in units of requests: recovery shortens existing waits, while slowing down cannot create extra burst credit. A named operation lane can serialize a logical scan independently of transport capacity. Lanes have no rate counters or API-specific windows. Sending rate comes from shared endpoint feedback, and cancelled queued work consumes no sending allowance.

The HTTP client negotiates HTTP/2 when the server advertises it and falls back to HTTP/1.1 otherwise. Multiplexing does not increase the scheduler’s concurrency allowance or imply an atomic provider snapshot.

Every HTTP request passes through a process-wide budget in [providers.rs](../../src/scheduling/providers.rs), keyed by URL origin (scheme, host and port). It supplies an adaptive origin-wide concurrency allowance, initially four responses in flight and bounded by a physical ceiling of 32, plus a cooldown shared across wallets, chain adapters and API paths. An initial conservative 100 ms start interval gradually falls toward zero after healthy replies. This ceiling is a resource bound, not an assumed provider quota.

Each public JSON `method`/`type` selector, or the adapter’s static operation label, has its own learned sending interval and concurrency window. Operations start with four in-flight responses; healthy responses grow that allowance up to 32, subject to stricter adapter limits. Overload reduces both origin-wide and affected-operation concurrency, retiring returned permits without cancelling admitted work. Sending intervals remain specific to the affected operation, while the origin cooldown pauses all methods on that provider. Parameters, wallets, paths, query parameters and credentials are not budget keys. Different origins remain independent. Budgets are per process, not shared with other application instances or other users of a public endpoint.

Related reads can declare one bounded group (up to 1,024 members as a memory bound). Every member independently acquires origin, operation and adapter capacity and pays its sending interval at admission. A group can use a burst no larger than the learned concurrency window; subsequent starts wait for interval replenishment. Ordinary requests wait for the accumulated sending intervals. An overload shrinks both the burst and sending rate. There is no up-front reservation for the full declared set, and cancelled queued members consume no sending time. Ready members fill available slots as admission permits, without response-order barriers. On failure, admitted responses settle and queued members stop; cancellation releases capacity. This uses learned endpoint feedback without API-specific request costs.

[Group transport](../../src/http/cohort.rs) sends related RPC/API reads through the ordinary retrying HTTP path. Each member records its actual receipt time; only a failed member retries. There is no separate group retry controller or acquisition timer. Callers retain adapter-specific state validation before publication. Solana keeps every validated account chunk once, reports the observed slot range, and permits different chunks to have different slots. Successful reads are not repeated to align banks. Only missing/minimum-context-slot responses require additional bounded account-read attempts. Complete account coverage is required before publishing any portfolio state.

When an adapter supplies a per-attempt policy, admission checks origin, operation and adapter budgets together before recording any start. Waiting for capacity, spacing or cooldown never reserves sending time in another budget. All permits live through response-body consumption and are released on cancellation or before retrying. Logical operation locks remain separate restrictions.

HTTP 429/503 overload responses pause queued and retried work across that provider. `Retry-After` accepts seconds or an HTTP date, including delays longer than ten seconds; an absent/invalid value uses exponential backoff. Ordinary transport failures impose retry cooldowns without reducing learned sending rate or concurrency. Late failures from the same admitted burst share one reduction. If an attempt admitted after that failure is also rejected, it provides new evidence that the allowance remains too high and causes another reduction. Each distinct throttling episode doubles the operation's start interval, from a 100 ms minimum slowdown up to 60 seconds; responses admitted before that failure extend the cooldown without multiplying that adjustment. Each congestion episode remembers the last interval accepted by healthy responses. Fresh healthy replies halve the interval back toward that recovery boundary; an unsuccessful faster probe establishes the newly slower boundary for the next episode. Beyond the boundary, eight healthy completed responses reduce the interval by one eighth. This restores pre-outage throughput without leaving a recovered provider at minute-long spacing for hundreds of replies. Initially a full window of healthy responses doubles operation concurrency; after congestion, a full window of healthy responses grows it by one slot. Fixed adapter ceilings contribute no additional learned rate. Idle time and responses admitted before the latest failure do not increase the rate. EVM and Solana JSON-RPC throttling, HyperCore cadence RPC 429s and Thru resource-exhaustion status feed into this provider cooldown too. Retries remain bounded: an exhausted quota or unavailable provider still fails honestly and retains prior committed data. Larger wallet sets queue more work rather than creating additional provider capacity.

There are two adapter admission scopes, matching the transports' contracts:

- `Endpoint::acquire`: one permit covers a logical call, including retries and response-body consumption. Serial endpoints use capacity one.
- `Endpoint::request(...).before_attempt`: each HTTP attempt independently obtains a permit and observes the configured lane/cooldown. [Http](../../src/http.rs) retains the permit through body decoding and releases it before a retry delay. Its 429 handling calls the policy's shared cooldown hook.

## Collection budgets and progress

[Collection](../../src/scheduling/collection/mod.rs) supplies task-local transport settings, request counters and an optional deadline. Optional bootstrap, head polling and the first complete collection have no overall deadline. Individual transport attempts and retry counts remain bounded. Required session metadata is joined within the adapter's collection graph; cached identities use ordinary Tokio `OnceCell` initialization and cancellation semantics.

After `Portfolio::apply_scoped_batch` accepts a batch, the worker's per-chain, per-wallet-scope baseline records the collection's elapsed duration. The measurement covers `read_sources`, including required discovery joins, queues, retries, quantities and prices; it excludes preceding head polling and optional bootstrap that does not join the collection. The baseline is the slowest successful duration in this session. Subsequent collections use a progress allowance of twice the greater of that duration and `request_timeout_seconds`. This is a stall watchdog, not an ETA or a cap on total successful work. Starting, completing and settling transport attempts move the deadline forward. Provider admission and retry waits extend it by their elapsed union, so concurrent waiters are counted once. A stalled attempt still consumes the allowance; individual request timeouts and API financial freshness remain independent. There is no request-count forecast. Only accepted batches teach the baseline. A learned deadline failure cancels work, releases its permits, retains the exact previous sources and clears that scope's baseline so its next attempt can relearn. Navigation and snapshot request IDs do not combine wallet scopes or reset their timings. Process restart clears timings.

HTTP uses a fixed `request_timeout_seconds` (default 30s), overridden when an adapter explicitly supplies a timeout. The timeout starts after admission and includes complete response-body transfer. JSON and bounded binary transfers share [one retry controller](../../src/http/retry.rs): up to three attempts for transient HTTP/network/body-transfer failures, or eight overload responses. HTTP 429/503 and explicit JSON-RPC throttling feed the same endpoint controller. Backoff grows exponentially from one second to 60 seconds; a valid `Retry-After` can require a longer wait. Empty, successfully validated results are successes, and permanent HTTP/application errors are returned without repeated transport retries. Complete malformed JSON is not retried. A one-attempt capability probe never gains hidden body retries; related RPC/API groups use the ordinary retry path, while state alignment stays with the adapter. HTTP 400 RPC errors retain their bounded-envelope validation. Extra attempts across the collection share `maximum_retries` (default 128), while existing per-call/round limits remain in place. There are no learned HTTP latency profiles.

The `i` panel shows stage, completed/active/queued requests, retries, elapsed time and admission waits. Before a baseline exists it says `learning baseline`; afterwards it shows the deadline. Only complete successful response bodies count as completed reads. Error envelopes do not count as successful responses. Progress is ephemeral `ChainStatus.progress`: it disappears after completion and does not create financial history samples or acknowledge durable snapshots.

API receipt observation is independent of timing control. `ResponseTimes` records successful response times without a timeout or watchdog. HyperCore and Lighter publish the actual first financial receipt time and describe the receipt-to-completion interval; identities do not claim quantities, and API sources do not claim a pinned cursor. HyperCore validates each perp server timestamp against that response’s receipt time (`max_state_age_seconds`), then revalidates account mode after financial reads finish. Shared learned collection timing governs how long work may run. EVM canonical revalidation, Solana account completeness and observation bounds and price/oracle checks remain with their adapters.

## Adapter declarations

| Source | Declaration / scope | Work and validation that remain in the adapter |
| --- | --- | --- |
| Solana | [mod.rs](../../src/chains/solana/mod.rs): configured RPC concurrency and a `program_scan` operation lane. [rpc.rs](../../src/chains/solana/rpc.rs): classify RPC methods and serialize program scans. [refresh.rs](../../src/chains/solana/refresh.rs): registry/inventory → price identities → snapshot/prices DAG. | Account batch construction, slot bounds, complete chunk validation, receipt resolution, protocol decoding, Jupiter/NAV valuation. |
| Jupiter | [jupiter.rs](../../src/chains/solana/jupiter.rs): shared adaptive origin controller, adapter concurrency ceiling of four, without credential-based rate assumptions. | URLs, headers, registry session cache, token trust and quote age. |
| Shared EVM chains | [batched.rs](../../src/chains/evm/protocols/batched.rs): one canonical `ReadBatch` scope on every EVM chain. [readers.rs](../../src/chains/evm/protocols/readers.rs) and [claims.rs](../../src/chains/evm/protocols/claims.rs): named independent readers and dependent receipt joins. [mod.rs](../../src/chains/evm/mod.rs): Monad's capacity-one RPC endpoint, shared with its native activity adapter. All EVM RPC calls also use the shared HTTP provider budget. | Serial Multicall chunks, ABI construction, conditional pagination, deployment/ownership checks, canonical block hashes and transactional discovery commits. |
| HyperCore | [mod.rs](../../src/chains/hyperliquid/mod.rs): configured endpoint concurrency. [refresh.rs](../../src/chains/hyperliquid/refresh.rs): mode/role identities precede one shared financial read group, with account-mode revalidation. | Info/RPC/Explorer bodies, account modes, venue identities and equity accounting. |
| Lighter | [mod.rs](../../src/chains/lighter/mod.rs): configured endpoint concurrency. [refresh.rs](../../src/chains/lighter/refresh.rs): prices overlap wallet accounts → deduplicated held pools. | Typed REST pages, owner/count checks, USDC equity, spot and pool-share accounting. |
| Thru | [mod.rs](../../src/chains/thru/mod.rs): per-origin serial operation lane shared by independent readers. [rpc.rs](../../src/chains/thru/rpc.rs): gRPC resource exhaustion feeds the shared adaptive transport without method costs or public-host quota assumptions. | gRPC framing/retries, account batch construction, ownership, common-slot and canonical-block checks. |
| Ethereum Blockscout / Avalanche Glacier activity | [Ethereum activity](../../src/chains/ethereum/activity.rs), [Avalanche activity](../../src/chains/avalanche/activity.rs): capacity-one queues. | Explorer queries, pagination, transaction identity and response decoding. |
| BSC Binplorer activity | [activity.rs](../../src/chains/bsc/activity.rs): per-origin capacity-one queue with the shared adaptive HTTP controller, without advertised-quota counters. | Binplorer URLs, key selection, activity/transaction parsing. |

Adapter budget ownership is explicit in each client. The HTTP provider budget combines paths on the same origin, while adapter-specific policies can apply stricter limits to selected methods or services. Independent providers can overlap.

## Batching and state

Batch layouts remain next to the RPC implementation: Solana account arrays, EVM Multicall ABI chunks and Thru protobuf account batches have different state and decoding contracts. The scheduler executes each declared batch as one task; it does not merge arbitrary financial reads, split a pinned snapshot or reuse quantities across refreshes.

The [tracker](../../src/tracker/mod.rs) owns per-chain refresh cadence, active chain/wallet scope and worker lifetime. Excluded workers wait without polling or head subscriptions; selected-wallet readers restrict discovery before requests. Bootstrap begins at first activation and runs independently of the refresh loop, so slow optional metadata cannot hold later polls, failed-head recovery or navigation. A queued in-app capture temporarily widens collection scope on chains with missing wallet readings. [Collection and publication flow](architecture.md#collection-scope). Bootstrap/session caches remain separate from recurring task graphs. The [model](../../src/model.rs) atomically applies complete source batches, and saved snapshots use that committed state.

[Scheduling tests](../../src/scheduling/tests.rs) cover dependency readiness, fan-in, invalid graphs, cancellation, scoped borrows, bounded fan-out, pacing, cooldown extension, adaptive provider spacing, combined admission and cancellation. [Transport tests](../../src/http/tests.rs) exercise shared origins, response capacity, HTTP throttling and `Retry-After` parsing. Chain fixtures cover actual request ordering, retries, batching and financial snapshot validation. Per-chain endpoints and ASCII graphs are linked from [network calls](network/README.md).

## Payload-bounded request groups

`pack` in [packing.rs](../../src/scheduling/packing.rs) partitions an ordered request inventory under independent item-count and estimated-byte limits. Oversized single items stay visible as singleton groups rather than being dropped. Adapters provide estimates and validate actual responses; estimates never authorize larger responses or replace current-state data. Thru uses this for shared wallet/market and dependent-account rounds. Its transport retains the hard byte cap and only splits groups after an actual oversized response, while endpoint admission and throttle retry behavior remain unchanged.
