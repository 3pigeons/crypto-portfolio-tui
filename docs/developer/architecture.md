# Architecture and data lifetimes

[Developer guides](README.md) · [Source map](source-layout.md) · [Request flows](network/README.md)

Crypto Portfolio TUI reads current wallet assets and DeFi positions from configured RPC and API providers, normalizes them into portfolio sources, and renders them in a terminal or emits JSON. The user runs and can modify the whole application. There is no tracker account, subscription or backend operated by this project.

## Live collection from configuration

Current holdings can be collected from wallet configuration alone. Startup does not require an existing portfolio archive or a local blockchain database to build and synchronize. Discovery identities and checkpoints are cached in memory during the session; quantities, ownership, rates, liabilities and reference prices are refreshed.

```text
portfolio.toml
    |
    v
config/file.rs: wallet assignments + optional chain overrides
    |
    v
config/mod.rs: environment overrides + validation
    |
    v
tracker/registry.rs: adapters and independent cadences
    |
    +---- chain worker A ---- bootstrap + head -> refresh ----+
    +---- chain worker B ---- bootstrap + head -> refresh ----+
    +---- chain worker C ---- bootstrap + head -> refresh ----+
                                                           |
                                              validated source batches
                                                           |
                                                   Portfolio::apply_batch
                                                           |
                                            committed totals and composition
                                                           |
                                                   terminal rendering
```

Each active worker starts session bootstrap and its continuous refresh loop as independent branches, without waiting for other chains. Bootstrap starts only when the chain first becomes active. Its completion does not gate subsequent polls, retries or navigation; adapters join required metadata inside their own refresh graphs. Later collections follow the configured slot, block or timer cadence. A worker can follow a provider head stream alongside its refresh loop. Thru uses the newest streamed finalized slot and polls when the stream is unavailable. The shared model applies a validated collection scope atomically. A failed batch leaves the previous committed sources visible with their original freshness and an error.

Workers use a [per-scope learned collection deadline](scheduling.md#collection-budgets-and-progress). Bootstrap and initial collection have no overall deadline; after a validated publication, the scope uses a progress allowance of twice the greater of its slowest successful duration and request timeout. Request activity moves the deadline forward; longer productive collections can continue. One-shot collection starts without a baseline. Individual HTTP attempts and retries remain bounded. The shared HTTP controller handles HTTP/JSON-RPC overload, backs off exponentially, and recovers rate after successful responses. Known admission/backoff waits do not consume the learned work allowance. Deadline failure cancels the scope before publication, retains previous sources and clears the baseline for the next attempt. Progress enters the status panel through worker events; adapters still own every financial freshness and coherent-state check.

`--once` and CLI `--snapshot` use the one-shot collector, which visits adapters sequentially. `--check-config`, `--demo` and standalone `--historical` do not start live workers. [CLI behavior and exit codes](../user/cli.md).

## Collection scope

`model/collection.rs` defines chain/address selection and configured wallet choices. `tracker/control.rs` turns that intent into each worker's active target. `app/input.rs` emits a scope action for live `c`/`w` navigation; `app/mod.rs` sends it to the engine. History/activity filters remain separate from live collection.

```text
Live chain/wallet selection -> Engine::select_scope
    |
    +-- excluded chain -> wait for control change (no head updates)
    +-- included chain -> retained all-wallet or selected-wallet reader
                              |
                         head -> due/forced refresh
                              |
                         validated scoped publication
                              |
                    retain other wallets as cached data
```

`tracker/wallets.rs` keeps a reader per visited wallet. Adapters restrict configured addresses before discovery, quantities and pricing. Readers share transport clients, endpoint budgets and immutable bootstrap metadata. EVM wallet readers own separate identity/checkpoint arrays, preventing one wallet's indices from being reused for another. Returning to a scope reuses its reader and immediately requests current state. Already-started reads finish in their original scope; navigation does not cancel them.

`model/publication.rs` validates the incoming scope and replaces only its sources. Paused wallet values retain their original timestamps and may have different cursors from refreshed wallets. The model leaves the chain's aggregate state cursor unset when those on-chain cursors differ; no shared state point is claimed for mixed-slot observations. Inactive-source errors remain visible but do not block the selected scope's live bars. The all-chain headline explicitly includes paused data.

A snapshot request overrides collection with all chains/all wallets. Each chain acknowledges one validated full-wallet batch under that request ID and then waits. Older in-flight batches and scoped batches cannot acknowledge the request. The application freezes the completed bar, restores the latest selected scope, and writes the frozen observation in the background. Cancellation restores selection as well. Failed batches retain values and do not acknowledge completion. CLI collection remains independent of TUI selection.

## Request techniques

| Technique | Current implementation | State contract |
| --- | --- | --- |
| EVM Multicall3 | Multiple contract reads share an `eth_call`; configured chunks run serially | Every chunk uses the selected canonical block hash, chain/block guards and protocol validation |
| Shared EVM read rounds | Ready requests from independent protocol readers share Multicall inputs; dependent reads join later rounds | One scoped block/hash; ordered results return to the originating reader |
| Solana account batching | Final wallet/protocol account keys are deduplicated and read in account batches; large inventories use a batch array or concurrent fallback | Every required chunk must validate; observation bounds remain visible, and different slots do not trigger rereads |
| Dependency scheduling | Shared DAG and fork/join helpers start work when its own inputs are ready | Required branches join before publication; failures cancel the affected scope |
| Independent provider branches | Token registries, wallet identity APIs and prices overlap RPC work when their inputs permit | API identities do not substitute for final on-chain quantities; quote freshness is checked separately |
| Deduplication | Repeated account keys, token metadata and price identities are collected once within the relevant refresh stages | Receipt shares and their underlying positions are not both counted as wallet equity |
| Session reuse | Registry downloads, discovered identities, directory mappings and provider capabilities are reused according to the chain flow | Cached identities never stand in for fresh balances or liabilities |
| Endpoint budgets | Shared adaptive concurrency, sending intervals and cooldowns respond to provider feedback; optional lanes serialize logical operations | Optimizations retain configured limits, retries and cancellation |

The exact branches and joins differ by chain. Solana RPC quantities retain their actual observation range without requiring different account calls to share one slot; EVM quantities use a canonical block hash. HyperCore, Lighter and indexed Kamino sources expose their API freshness rather than claiming a common RPC cursor. Prices are reference values fetched separately from state reads.

The [per-chain documents](network/README.md) list actual endpoints, methods, ASCII graphs, recurring requests and on-demand activity. The [scheduling contract](scheduling.md) describes shared execution mechanics. Neither a contract-read count nor the sum of overlapping request times establishes end-to-end startup latency.

## State ownership

| Data | Lifetime / location | Used to reconstruct live holdings? |
| --- | --- | --- |
| Wallets and provider settings | User's config file | Yes: select addresses, chains and settings |
| Discovery identities, checkpoints and capabilities | Current process memory | Used to schedule current reads; rebuilt after restart |
| Current quantities, quotes and portfolio sources | Current process memory | Fresh collection; failed updates retain previous committed sources |
| Live stacked-bar history | Bounded session memory | No |
| Explicit historical observations | User's `snapshots/` directory or `--snapshots-dir` | No; read for historical browsing |
| Recent activity cache | `activity-cache.json` beside the config | No; replaceable recent-transaction list |
| Optional JSONL recording | Explicit `--record` destination | No |

The live collector does not depend on a persistent holdings database. The application does have optional local persistence for history, activity and recordings; those files remain under the user's control. External RPC and data providers still receive requests needed for discovery, quantities and prices.

## Implementation routes

| Work | Entry point |
| --- | --- |
| CLI modes and offline checks | [app/cli.rs](../../src/app/cli.rs) |
| Worker lifecycle and cadence | [tracker/worker.rs](../../src/tracker/worker.rs) |
| Normalized sources and atomic application | [model.rs](../../src/model.rs), [scoped publication](../../src/model/publication.rs) |
| Shared dependency execution and batching | [scheduling/](../../src/scheduling) |
| EVM canonical refresh | [evm/refresh/mod.rs](../../src/chains/evm/refresh/mod.rs) |
| Shared EVM protocol batching | [protocols/batched.rs](../../src/chains/evm/protocols/batched.rs) |
| Solana discovery/snapshot/price graph | [solana/refresh.rs](../../src/chains/solana/refresh.rs) |
| Explicit durable history | [snapshots/](../../src/snapshots) |
| Recent activity orchestration | [activity/](../../src/activity) |

For contribution tasks, follow [AGENTS.md](../../AGENTS.md) and [CONTRIBUTING.md](../../CONTRIBUTING.md). Use fixture-based tests for request dependencies, accounting and failure retention. Performance changes preserve state validation and publication semantics.

Bitcoin uses indexed address summaries rather than UTXO or transaction scans. Its scheduling cursor is a local UTC timer; financial sources retain actual address response times and null state cursors. Confirmed satoshis plus signed mempool changes form each configured address balance. The [Bitcoin call flow](network/bitcoin.md) describes identity reuse, quote joining and publication.
