# Source layout

[Developer guides](README.md) · [Architecture](architecture.md)

Chain-specific code belongs under `src/chains/{chain}/`. Shared configuration, scheduling, portfolio state and terminal rendering have separate homes. [Wallet configuration](../user/configuration.md) expands file syntax into the per-chain settings described below.

```text
src/
├── main.rs                 Runtime entry point: app::start()
├── app/
│   ├── mod.rs              App state, event loop and action execution
│   ├── cli.rs              CLI flags, one-shot modes and startup
│   ├── input.rs            Per-panel key routing and explicit I/O actions
│   ├── input/tests.rs      Key priorities, refresh scope and overlay behavior
│   ├── activity.rs         Explicit activity refresh/detail actions
│   └── snapshots.rs        Queued capture, background writes and completion
├── lib.rs                  Library module declarations
├── activity/               Chain-neutral on-demand account history
│   ├── mod.rs              Shared exports
│   ├── types.rs            Transaction/wallet records and display-text sanitation
│   ├── reader.rs           Reader interface and bridge to live native adapters
│   ├── client.rs           Registered-reader collection, count limits and failure retention
│   ├── jobs.rs             Cancellable background refresh/detail requests
│   └── store.rs            Atomic replaceable on-disk activity cache
├── chains/
│   ├── mod.rs              Supported chain modules
│   ├── reference_prices.rs Shared reference-quote parsing and freshness checks
│   ├── bitcoin/
│   │   ├── mod.rs          Bitcoin adapter, local cadence and scoped transport
│   │   ├── api.rs          Mainnet guard and exact address-summary balances
│   │   └── refresh.rs      Balance/quote joins and API-backed source publication
│   ├── ethereum/
│   │   ├── mod.rs          Ethereum adapter and activity registration
│   │   ├── activity.rs     Ethereum-only Blockscout reader and provider selection
│   │   └── activity/
│   │       └── transaction.rs  Explorer transaction normalization
│   ├── avalanche/
│   │   ├── mod.rs          C-Chain adapter and EVM configuration mapping
│   │   ├── deployments.rs  Verified Avalanche Aave v2/v3 and Uniswap identities
│   │   ├── activity.rs     Avalanche-only Glacier wallet activity and queue
│   │   └── activity/
│   │       ├── transaction.rs  C-Chain transaction normalization
│   │       └── transfers.rs    Wallet-scoped transfer notes
│   ├── arbitrum/
│   │   ├── mod.rs          Arbitrum One adapter and EVM configuration mapping
│   │   └── deployments.rs  Verified Arbitrum One contract identities
│   ├── base/
│   │   ├── mod.rs          Base adapter and EVM configuration mapping
│   │   └── deployments.rs  Verified Base contract identities
│   ├── bsc/
│   │   ├── mod.rs          BSC adapter and EVM configuration mapping
│   │   ├── deployments.rs  Verified BSC contract identities
│   │   ├── activity.rs     BSC-only Binplorer wallet activity and provider selection
│   │   └── activity/
│   │       └── transaction.rs  Exact BSC transaction normalization
│   ├── monad/
│   │   ├── mod.rs          Monad adapter and EVM configuration mapping
│   │   ├── deployments.rs  Verified Monad contract identities
│   │   ├── staking.rs      Current MON stake, pending activations and validator rewards
│   │   ├── staking/       Read-only precompile ABI and current delegation enumeration
│   │   ├── activity.rs     Bounded MIP-16 sender/recipient history and pagination
│   │   └── activity/       Query cursor validation and recorded execution details
│   ├── robinhood/
│   │   ├── mod.rs          Robinhood adapter and EVM configuration mapping
│   │   ├── bootstrap.rs    Issuer asset-identity normalization
│   │   └── deployments.rs  Verified Robinhood contract identities
│   ├── evm/
│   │   ├── mod.rs          Adapter wiring and session state
│   │   ├── network.rs      Chain IDs, namespaces and deployment selection
│   │   ├── bootstrap.rs    Mainnet check and chain-local token identities
│   │   ├── bootstrap/      Shared session registry downloads by URL
│   │   ├── scope.rs        Wallet-local discovery state with shared transport
│   │   ├── reconciliation.rs  Wallet events and discovery checkpoints
│   │   ├── reconciliation/    Scoped standard logs, Monad query pages and validation
│   │   ├── rpc.rs          Hash-pinned RPC and Multicall guards
│   │   ├── abi.rs          Shared EVM ABI definitions
│   │   ├── refresh/
│   │   │   ├── mod.rs      Collect → construct → quote → validate → value → commit
│   │   │   ├── collect.rs  Block-pinned balances, identities and metadata
│   │   │   ├── positions.rs  Normalized wallet/protocol position construction
│   │   │   └── pricing.rs  Quote selection and position valuation
│   │   ├── prices.rs       DefiLlama quotes
│   │   ├── valuation.rs    Component pricing and debt handling
│   │   └── protocols/
│   │       ├── mod.rs      Protocol result types, catalogs and nested receipt expansion
│   │       ├── batched.rs  Shared canonical read-round scope for every EVM chain
│   │       ├── readers.rs Independent enabled readers and identity merges
│   │       ├── uniswap_v4/inventory.rs  Native Routescan NFT identity pages and pacing
│   │       ├── uniswap_v4/configured.rs Per-wallet ID hints and canonical ownership proof
│   │       ├── claims.rs  Dependent receipt claims and owned session updates
│   │       ├── wallet_inventory.rs Paginated Routescan token identities
│   │       └── …          Curve/Convex, GMX, lending, vault and Uniswap readers
│   ├── thru/
│   │   ├── mod.rs          Betanet adapter and shared session state
│   │   ├── activity.rs     Decoded account transaction history and details
│   │   ├── addresses.rs    Checksummed ta addresses and token derivation
│   │   ├── bootstrap.rs    Chain identity and optional mint discovery
│   │   ├── proto.rs        Typed read-only protobuf schema subset
│   │   ├── rpc.rs          Bounded gRPC-Web framing, status and transport
│   │   ├── stream.rs       Finalized height subscription and reconnects
│   │   ├── accounts.rs     Account batches, metadata and token layouts
│   │   ├── protocols/      Betanet discovery, spot escrow and LP receipts
│   │   └── refresh.rs      Common-slot ownership/balances; no USD prices
│   ├── lighter/
│   │   ├── mod.rs          Adapter and local-time cadence
│   │   ├── api.rs          Public REST transport, account pages and response types
│   │   ├── refresh.rs      Concurrent wallets/prices and held-pool reads
│   │   ├── positions.rs    Spot, trading equity, pool shares and coverage
│   │   └── staking.rs      LIT staking pool conversion and pending unstakes
│   ├── hyperliquid/
│   │   ├── mod.rs          Adapter, Info transport and Core head
│   │   ├── activity.rs     On-demand Core action/ledger history and hash merging
│   │   ├── activity/       Recorded action/event parsing and readable summaries
│   │   ├── bootstrap.rs    Session perp-venue identities
│   │   ├── markets.rs      Spot metadata and mark conversion
│   │   └── refresh.rs      Recurring accounts and equity accounting
│   └── solana/
│       ├── mod.rs          Adapter wiring and session state
│       ├── activity.rs     Signature lists and on-demand transaction details
│       ├── bootstrap.rs    Registry and receipt address directories
│       ├── discovery.rs    Recurring inventory and dependency resolution
│       ├── discovery/      Early wallet-authority scans shared by protocol stages
│       ├── rpc.rs          RPC transport and request-budget integration
│       ├── snapshot.rs     Validated account batches with observation bounds
│       ├── snapshot/parts.rs Completed chunks retained without slot alignment
│       ├── wallets.rs      Wallet inventory, balances and valuation
│       ├── valuation.rs    Common Jupiter/NAV protocol-component pricing
│       ├── refresh.rs      Snapshot/price pipeline and source collection
│       ├── jupiter.rs      Jupiter registry and price client
│       ├── nav.rs          On-chain staking/receipt conversions
│       └── protocols/
│           ├── kamino.rs   Separate indexed lending/Multiply source
│           ├── lending/    Plans, account checks, discovery, dependencies, snapshot decoding and math
│           ├── lp/         Discovery, dependencies, snapshot decoding, exact quantities, layouts and math
│           └── positions/ Native stake, JUP staking, Save and Kamino vaults
├── config/
│   ├── mod.rs              TOML loading, shared wallet/filter/chart settings
│   ├── file.rs             Top-level wallet assignments and chain overrides
│   ├── ethereum.rs         Ethereum names for shared EVM configuration
│   ├── avalanche.rs        C-Chain defaults and supported protocol switches
│   ├── arbitrum.rs         Arbitrum One defaults and supported protocol switches
│   ├── base.rs             Base defaults and supported protocol switches
│   ├── bsc.rs              BSC defaults and supported protocol switches
│   ├── activity.rs         Shared activity settings aggregate; compatible TOML keys
│   ├── collection.rs       Shared work, progress, request and retry bounds
│   ├── ethereum/
│   │   └── activity.rs     Blockscout defaults and validation
│   ├── avalanche/
│   │   └── activity.rs     Glacier defaults and validation
│   ├── bsc/
│   │   └── activity.rs     Binplorer defaults and validation
│   ├── monad.rs            Monad defaults and supported protocol switches
│   ├── robinhood.rs        Robinhood defaults and supported protocol switches
│   ├── evm.rs              Shared EVM settings and validation
│   ├── bitcoin.rs          Mainnet address validation and balance API settings
│   ├── prices.rs           Shared reference-price settings
│   ├── hyperliquid.rs      HyperCore settings, defaults and validation
│   ├── lighter.rs          Lighter API, time cadence and account limits
│   ├── solana.rs           Solana settings, defaults and validation
│   └── thru.rs             Betanet settings, token identities and validation
├── snapshots/              Explicit durable historical observations
│   ├── mod.rs              Versioned capture data and coverage metadata
│   ├── allocation.rs       Saved USD assets/debt grouping and reconciliation
│   ├── coverage.rs         Stable missing-holding/source identities and changes
│   ├── pending.rs          Queued live-bar capture after outstanding publications
│   ├── store.rs            Atomic per-trigger JSON persistence
│   └── archive.rs          Incremental read-only loading across restarts
├── scheduling/
│   ├── mod.rs              Shared scheduling exports
│   ├── dag.rs              Typed scoped task graphs and dependency readiness
│   ├── batch.rs            Scoped ready-read batching and ordered reply routing
│   ├── batch_tests.rs      Batch rounds, API waits, failures and reply contracts
│   ├── parallel.rs         Named fork/join graphs
│   ├── fanout.rs           Bounded ordered/unordered request sets
│   ├── capacity.rs         Adaptive concurrency and cancellation-safe permits
│   ├── budget.rs           Combined admission, concurrency, pacing and cooldowns
│   ├── providers.rs        Process-wide HTTP origin budgets
│   ├── collection/         Per-scope learned deadlines, request progress and receipt times
│   └── tests.rs            Shared execution/admission contracts
├── tracker/
│   ├── mod.rs              Shared tracker exports
│   ├── adapter.rs          ChainAdapter contract and runtime settings
│   ├── registry.rs         Supported adapters and configured cadences
│   ├── schedule.rs         Refresh-cursor advancement and regression handling
│   ├── control.rs          Selection and temporary snapshot collection targets
│   ├── wallets.rs          Retained wallet-specific readers and shared transport
│   ├── worker.rs           Active-scope bootstrap, head updates and refreshes
│   ├── publication.rs      Apply results, acknowledge captures and record JSONL
│   ├── engine.rs           Worker lifetime and collection-control API
│   └── snapshot.rs         One-shot CLI portfolio collection
├── model.rs                Normalized sources, totals and session history
├── model/
│   ├── collection.rs       Collection scope, wallet choices and paused state
│   └── publication.rs      Validate and atomically replace a selected scope
├── http.rs                 Common transport and retries
├── http/retry.rs           Shared transient/overload retry decisions
├── http/cohort.rs          Explicit same-origin request groups under shared budgets
├── http/operation.rs       Public call selectors for adaptive operation pacing
├── http/timing.rs          Admission-excluded service timing and response progress
├── demo.rs                 Offline sample portfolio
└── ui/
    ├── mod.rs              Main draw function, tables and presentation helpers
    ├── view.rs             Focus, filtering, selection and expansion state
    ├── activity.rs         Embedded recent transaction column, filters and details
    ├── details.rs          Live position summary, source information and accounting notes
    ├── historical.rs       Saved-observation browsing and offline history
    ├── historical/
    │   ├── dashboard.rs    Combined history/activity page and responsive layout
    │   └── allocation.rs   Saved allocation bars, grouping and Others
    ├── chain_status.rs     Compact chain health strip and live status panel
    ├── issues.rs           Diagnostic grouping, footer summary and full reports
    ├── issues/coverage.rs  Explicit support limits shown as coverage information
    ├── legend.rs           Chart/legend comparison and Others drilldown
    └── live_chart/
        ├── mod.rs          Live-chart exports
        ├── data.rs         Sample scope, visible window and Others grouping
        ├── colors.rs       Stable asset palette
        ├── render.rs       USD scale, raster bands, columns and inline legend
        └── tests.rs        Chart geometry, colors and grouping fixtures
```

## Reading routes

Follow one keypress:

```text
main.rs -> app/cli.rs -> app/mod.rs event loop
                           |
                           v
                     app/input.rs
                     select the active panel's key handler
                           |
                           v
                     explicit Action -> App::execute
                           +-> local navigation: View
                           +-> live selection: Engine::select_scope
                           +-> portfolio refresh: Engine::refresh_now
                           +-> activity: app/activity.rs
                           +-> capture: app/snapshots.rs
```

Follow one live refresh:

```text
tracker/registry.rs -> tracker/worker.rs -> adapter.read_sources
                                                |
                                         chain refresh pipeline
                                                |
                                      complete SourceResult batch
                                                |
tracker/publication.rs <- worker Event::Refreshed <----+
        |
        v
Portfolio::apply_scoped_batch -> sample -> UI watch receiver
```

For EVM, start at `chains/evm/refresh/mod.rs`: discovery/collection and position construction precede quote retrieval, a final canonical-block check, valuation and transactional discovery commit. Recent user transactions are owned by chain activity modules; `chains/evm/reconciliation.rs` handles portfolio discovery events between successful refreshes.

## Boundaries

- **Bootstrap** retains session identities and capabilities. Mutable balances, rates, equity and prices are reread by the recurring pipeline. Some combined API responses include metadata with fresh quotes; their chain docs explain that lifetime.
- **Discovery** identifies accounts and dependencies. On Solana and Ethereum, its preliminary quantities cannot substitute for the final common-state reads. HyperCore and indexed Kamino sources explicitly report their different API state semantics.
- **Protocol readers** stay inside the owning chain. Solana's account layouts and PDA discovery are not shared Ethereum abstractions. Reusable portfolio concepts belong in `model.rs`; transport retry policy belongs in `http.rs`.
- **EVM readers** are shared between Ethereum, Arbitrum, Avalanche, Base, Monad, BSC and Robinhood, with explicit network profiles selecting deployment identities, chain IDs and price namespaces. Ethereum's adapter delegates portfolio reads to EVM and owns its indexed activity registration. Its public module re-exports the shared ABI/price/protocol modules; Arbitrum, Avalanche, Base, Monad, BSC and Robinhood supply their own adapters/settings/deployments. Changing an RPC URL alone never changes the network profile or assumes the same contracts exist elsewhere.
- **Activity** under `activity/` owns chain-neutral records, the `ActivityReader` interface, collection, background jobs and persistence. Each adapter registers its optional reader locally through `ChainAdapter::activity_reader`; unsupported adapters return none. Ethereum/Blockscout, Avalanche/Glacier and BSC/Binplorer live under their respective chain activity modules. Native readers bridge to the same live adapter and share its endpoint budget. Registration performs no network requests. The shared client contains no provider enum or chain allowlist.
- **Configuration** expands top-level wallet assignments and chain overrides in `config/file.rs`. `config/mod.rs` owns loading, environment overrides, shared filters and `ChainSettings`; per-chain modules own defaults and validation. It re-exports settings types for convenient imports such as `config::EthereumConfig`.
- **Shared scheduling** in [scheduling/](../../src/scheduling) executes typed DAGs, fork/join graphs, scoped read batches, bounded request sets, endpoint admission and collection budgets/progress. HTTP reports request progress and admission waits; adapters retain financial freshness and state validation. Adapters declare dependencies, transport batching and provider-specific limits. See [the scheduling contract](scheduling.md).
- **The tracker** owns refresh cadence, worker lifecycle and publication. Adapters own their `ChainAdapter` implementations. UI filtering and rendering do not make network requests.
- **The UI** exports `View`, `Focus` and `draw` through `ui`, keeping callers independent of its internal files. Its state and legend rendering are separate from the main layout.

Canonical chain imports use `crypto_portfolio_tui::chains::{bitcoin,solana,ethereum,arbitrum,avalanche,base,monad,bsc,robinhood,hyperliquid,lighter,thru}`. Shared EVM implementation is under `chains::evm`. For example, the Jupiter client is at `chains::solana::jupiter` and direct Solana LP readers are at `chains::solana::protocols::lp`. Tests and examples use these same module paths.

## Adding a chain

1. Add settings/defaults/validation in `config/{chain}.rs`; register the variant and environment handling in `config/mod.rs`, and deserialization in `config/file.rs`.
2. Add `chains/{chain}/mod.rs`, declare it in `chains/mod.rs`, and implement `tracker::ChainAdapter` on the adapter there.
3. Keep session work in a bootstrap entry point and recurring collection in a refresh entry point. Declare dependencies with the shared `scheduling::Dag` or named parallel helpers; use shared `Endpoint` admission and fan-out helpers. Place RPC construction, batching, protocol readers and validation below the chain.
4. Register the adapter, cursor cadence and polling interval in `tracker::adapters` ([registry.rs](../../src/tracker/registry.rs)). Implement `ChainAdapter::wallet_addresses` and `for_wallet` so the worker can restrict discovery before network requests. A wallet reader must share transport budgets and immutable bootstrap metadata while keeping wallet-indexed discovery state correctly scoped. Reuse the existing worker and aggregation rather than adding another UI timer.
5. Return uniquely keyed normalized sources. Populate `state_cursor` only when the data actually shares a validated RPC state point; expose API freshness and unsupported claims honestly.
6. For activity support, implement/register a reader through the owning adapter. Keep provider transport/parsing under `chains/{chain}/activity` and provider defaults/validation under `config/{chain}/activity.rs`. The common client needs no provider branch.
7. Add fixture-based coverage for accounting, failure retention and publication. Update configuration examples, [network-call documentation](network/README.md) and the UI cursor-unit label if needed.

For another EVM network, extend the explicit EVM network profile and deployment tables as Base does. Verify its native currency, chain ID, token-list/price namespaces, deployed protocol contracts and discovery services; use the shared canonical read pipeline only after those match. Do not enable Ethereum-only readers by inheriting its protocol defaults wholesale.

Existing [integration tests](../../tests) exercise chain readers, the shared scheduler, atomic snapshots, history, and UI behavior. No live API requests are required for the test suite.
