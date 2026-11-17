# Contributor instructions

Crypto Portfolio TUI is a read-only Rust application for wallet-derived multichain balances and DeFi positions. It has a terminal interface and headless JSON modes. It is MIT licensed. Human and agent contributions follow the same contracts.

## Read first

- [README](README.md): product scope, supported chains, installation and CLI.
- [Configuration](docs/user/configuration.md): wallet-first TOML and optional chain overrides.
- [Agent usage](docs/user/cli.md): offline commands, JSON and exit codes.
- [Architecture](docs/developer/architecture.md): live collection, batching and data lifetimes.
- [Source map](docs/developer/source-layout.md): ownership and reading routes.
- [Network flows](docs/developer/network/README.md): endpoints, request ordering and joins by chain.
- [Contributing](CONTRIBUTING.md): development and verification workflow.

## Commands

```sh
cargo run --locked -- --demo --preview
cargo run --locked -- --config portfolio.toml --check-config
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
```

The demo and config check are offline. Tests use fixtures/local mock servers. Run focused tests for the affected behavior first. Broaden to the full suite for shared configuration, scheduling, model/accounting, CLI or adapter changes. Do not replace fixture verification with calls to public RPC services. Live profiling is separate, explicitly selected work.

Use the pinned `rust-toolchain.toml` for development. [CI and releases](docs/developer/ci.md) describes coverage, dependency policy, workflow validation and package checks. Keep workflow action references pinned and do not weaken coverage or advisory checks to make a change pass.

## Source boundaries

- Chain transport, deployments, discovery, pricing adapters and activity providers belong under `src/chains/{chain}/`. Shared EVM readers are under `src/chains/evm/`; deployments remain network-specific.
- `src/config/file.rs` expands file syntax into existing typed settings. `config/mod.rs` loads/validates them and handles environment overrides. Per-chain defaults stay in `config/{chain}.rs`.
- Shared dependency execution, ready-read batching, concurrency and pacing belong under `src/scheduling/`. Adapters supply calls, limits and validation.
- `src/tracker/` owns workers, cadence and publication. `src/model.rs` owns normalized positions and totals. `src/ui/` renders committed state; it does not fetch provider data.
- `src/activity/` is chain-neutral orchestration and storage. Provider-specific activity stays with its chain. `src/snapshots/` owns explicit durable history.

## Accounting and freshness

Keep exact integer/decimal math. Preserve liabilities, receipt deduplication, token acceptance and ignored-asset semantics. Missing liability prices or unsupported conversions must remain visible as unknown/unpriced claims; never silently treat them as zero.

Solana account batches may observe different slots. Keep their actual observation range, leave shared state cursors unset for multi-slot reads, and expose this as a coverage limitation. EVM reads use the chosen canonical block hash and retain chain/block guards, deployment and ownership checks, and final canonical revalidation. API-backed sources describe their own freshness; do not give them an invented pinned cursor. Discovery hints identify accounts, not final quantities.

Only publish a complete validated chain batch. On failure retain prior committed sources and their original freshness. Keep session identity caches separate from current balances, rates and prices. Preserve endpoint budgets and cancellation when changing scheduling.

## Scope and data

Keep code readable: small modules, named stages, explicit ownership, and bootstrap/refresh names that describe lifetime. Prefer existing shared abstractions over chain-specific copies. Update the relevant call-flow document when calls or dependencies change; those documents describe current behavior, without performance diaries or speculative optimization lists.

Do not overwrite a user's `portfolio.toml`, snapshots, activity cache or recordings unless the task calls for it. Use temporary directories in tests. Keep private config and provider credentials out of fixtures, logs, examples and commits. Public examples use placeholders and `--check-config` before live collection.

Describe implemented behavior, coverage, validation and limitations precisely. Keep contribution instructions focused on the repository's implementation and workflow.
