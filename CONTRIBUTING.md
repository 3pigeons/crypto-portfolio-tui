# Contributing

[README](README.md) · [Agent instructions](AGENTS.md) · [Source layout](docs/developer/source-layout.md)

Contributions can add chains or protocol positions, improve data correctness, reduce network calls, improve the TUI, or clarify documentation. Keep the change focused and make its resulting behavior easy to review.

Report vulnerabilities privately through the [3pigeons security policy](https://github.com/3pigeons/.github/blob/main/SECURITY.md).

## Set up

Install Rust through rustup, then from this checkout (the repository installs its pinned toolchain):

```sh
cargo build --locked
cargo run --locked -- --demo --preview
```

The preview needs no wallet, terminal session, RPC endpoint or API key. `cargo run --locked -- --demo` opens the interactive offline TUI. A personal config is only needed for live work; see [configuration](docs/user/configuration.md).

## Find the code

| Change | Start here | Relevant checks |
| --- | --- | --- |
| Wallet syntax, settings or defaults | `src/config/file.rs`, `src/config/mod.rs`, `src/config/{chain}.rs` | `tests/configuration.rs`, `tests/configuration_cli.rs`, affected chain tests |
| CLI or application actions | `src/app/cli.rs`, `src/app/input.rs` | `tests/snapshot_cli.rs`, configuration CLI tests, input unit tests |
| Chain/protocol accounting | `src/chains/{chain}/`, shared `src/chains/evm/protocols/` | Matching chain/protocol integration tests |
| Startup/network scheduling | `src/scheduling/`, adapter refresh entry point | Scheduler tests, matching adapter fixtures and call-flow docs |
| Totals or publication | `src/model.rs`, `src/tracker/` | Portfolio, composition, refresh, snapshot and coverage tests |
| TUI or history | `src/ui/`, `src/snapshots/` | Layout/chart/history tests and offline preview |
| Recent activity | Chain's activity reader, then `src/activity/` | Matching provider parser/client fixtures and history/activity layout tests |

Start with the [architecture](docs/developer/architecture.md) for execution and data lifetimes. For a new chain, follow [Adding a chain](docs/developer/source-layout.md#adding-a-chain). For a protocol, verify its deployment identities and accounting from primary sources, add a reader under the appropriate chain, and expose settings through that chain's typed config. Add new chains to the file parser, adapter registry, configuration guide and coverage table. Keep identity discovery, same-state quantities and separate reference prices explicit.

## Verify

Run tests that exercise the changed behavior, including invalid or incomplete provider responses where accounting is affected. Mock services should prove request ordering, batching and failure retention where relevant. A cosmetic/doc change does not need a new test that merely mirrors the edit.

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
```

The full test suite requires no live RPC credentials or real wallets. Live profiling is optional and separate: explain the selected chain/configuration and distinguish HTTP attempts, RPC operations, contract reads, provider waits and end-to-end latency. Never remove state guards to improve a benchmark. Keep the live corpus and its outputs under the ignored `benchmarks/` directory.

Pull requests run these checks on GitHub, plus tests on Linux and macOS, MSRV/latest-stable compilation, a 90% line coverage floor, documentation/workflow checks, dependency auditing and package verification. See [CI and releases](docs/developer/ci.md) for local coverage commands, artifacts, dependency policy and tag-based draft releases. The `CI result` check must pass before merge.

## Describe the change

State the problem and resulting behavior, then relevant validation and remaining limitations. Include a deterministic preview or reproduction for UI changes when useful. Update configuration examples for new user-facing fields, and update the chain's [network flow](docs/developer/network/README.md) for changed calls or dependencies. Keep call-flow docs about the current flow.

Do not commit personal wallet config, cached activity, historical snapshots, recordings or credential-bearing URLs. Preserve existing configuration and saved-file compatibility unless a migration is part of the change. Tests should write to isolated temporary directories.

Before preparing a source release, inspect `cargo package --list --allow-dirty --offline --locked`. The manifest explicitly excludes the default local config files, activity cache, snapshots directory and JSONL recordings; custom personal paths need their own exclusions. Keep the agent docs, examples and license in the package.

## License

Contributions are provided under the project's [MIT license](LICENSE). Preserve attribution and applicable licenses for third-party code and data.
