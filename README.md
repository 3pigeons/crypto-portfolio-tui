# Crypto Portfolio TUI

[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![Rust: 1.94+](https://img.shields.io/badge/rust-1.94%2B-orange?logo=rust)](Cargo.toml)
[![TUI: Ratatui](https://img.shields.io/badge/TUI-Ratatui-purple)](https://ratatui.rs)
[![Chains: 12](https://img.shields.io/badge/chains-12-blue)](docs/user/coverage.md)

A free, MIT-licensed Rust terminal portfolio tracker for multichain wallets and DeFi positions. Add public wallet addresses to track token balances, liquidity pools, lending, borrowing, staking and trading accounts from your terminal.

Run the tracker yourself. Your configuration, activity cache and historical snapshots stay on your machine. Read, modify and extend the code. Your computer makes the RPC and data-provider requests directly; there is no tracker account or subscription. Providers still receive the addresses and requests needed to serve their data. [Exact network calls](docs/developer/network/README.md).

## Preview

![Offline demo showing synthetic wallet balances, lending positions, a stacked allocation chart and chain status](docs/user/media/portfolio-tour.gif)

The offline demo shows how to browse wallet assets, inspect lending positions and open chain status. [Watch the allocation and filter demos](docs/user/previews.md).

## Start from your wallets

Live tracking starts from public wallet addresses and current provider data. There is no local blockchain database to build or synchronize, and saved portfolio history is optional. Session caches reuse discovered identities; quantities, ownership, liabilities and prices are refreshed.

The collectors reduce round trips with EVM Multicall3, Solana account batches, deduplicated reads and prices, shared ready-read batching across EVM chains, and overlapping independent RPC/API branches. Each chain has its own worker and refresh cadence. State guards and atomic publication remain part of that request flow. [Architecture and data lifetimes](docs/developer/architecture.md) · [Call graphs and endpoints](docs/developer/network/README.md).

## Try it

Supports Linux and macOS; requires Rust 1.94 or newer. Use a terminal at least 70 columns by 23 rows; 120+ columns is more comfortable.

From this checkout:

```sh
cargo run --release --locked -- --demo
```

The demo works offline. To install the executable locally:

```sh
cargo install --path . --locked
crypto-portfolio-tui --demo
```

These commands build from source; they do not depend on a published crates.io package.

## Track your wallets

Save your wallet configuration as `portfolio.toml`. Define each address once with the chains you want to track.

```toml
[[wallets]]
label = "Main Solana"
address = "YOUR_SOLANA_PUBLIC_ADDRESS"
chains = ["solana"]

[[wallets]]
label = "Main EVM"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["ethereum", "base", "arbitrum"]
```

Replace the placeholders with real public addresses. Include only chains you want to query. No seed phrases, private keys, wallet connection or signing permissions are required.

From the directory containing `portfolio.toml`, pass its path with `--config`.

```sh
crypto-portfolio-tui --config ./portfolio.toml --check-config  # Validate offline
crypto-portfolio-tui --config ./portfolio.toml                 # Start live tracking
```

You can pass an absolute path from any directory. If you omit `--config`, the app looks for `portfolio.toml` in your current working directory.

Supported protocols and public endpoints have defaults. `[chains.<name>]` sections are optional overrides. Wallets are configured only in top-level `[[wallets]]` entries. See the [small example](portfolio.example.toml), [configuration guide](docs/user/configuration.md), and [advanced reference](docs/user/config-reference.toml).

If startup is slow with many Solana wallets, see [how to configure a Helius RPC](docs/user/configuration.md#slow-startup-with-many-solana-wallets).

## Coverage

| Chain identifier | Positions tracked in addition to native/curated wallet assets |
| --- | --- |
| `bitcoin` | Native BTC per configured mainnet address, including unconfirmed net balance |
| `solana` | Kamino lending/borrowing/Multiply and liquidity vaults; JupLend; Project0; Save; native stake; Jupiter JUP staking; PumpSwap, Orca, Meteora and Raydium LPs |
| `ethereum` | Aave; Compound III; Morpho; Spark/Sky; Maple/Syrup; Fluid; Pendle; Curve/Convex; Uniswap v3/v4 and configured v2 pairs |
| `base` | Aave; Compound III; Morpho; Uniswap v3/v4 |
| `arbitrum` | Aave; Compound III; Morpho; Uniswap v3/v4; GMX v2 GM/GLV pools |
| `avalanche` | Aave; Uniswap v3/v4; GMX v2 GM/GLV pools |
| `bsc` | Venus; Aave; Morpho Blue and Vault V1; PancakeSwap v3 with supported farm custody; Uniswap v3/v4 |
| `monad` | Current native MON delegations (withdrawals excluded); Aave; Neverland; Curvance; Morpho; Uniswap v3/v4 |
| `robinhood` | Morpho; Uniswap v3/v4; issuer token identities |
| `hyperliquid` | HyperCore spot, perpetuals, vault deposits, staking and supported account modes |
| `lighter` | Core spot/perpetual account equity, supported pool shares and LIT staking/unstaking |
| `thru` | Thru betanet wallet balances, seated spot CLOB balances/order escrow and AMM LP receipts; intentionally unpriced |

Support means the implemented position types, not every feature of each protocol. For example, v4 NFT discovery may require an indexer, custom-hook positions can remain unpriced, and EVM wallet discovery uses curated/configured identities with chain-specific indexers. [Detailed coverage and limitations](docs/user/coverage.md) · [Request flows by chain](docs/developer/network/README.md).

## Live tracking and history

Each active chain refreshes independently. Chain and wallet selection pauses portfolio requests outside that scope and retains cached holdings with their original timestamps. A successful refresh publishes its selected scope atomically; failed reads retain the preceding values. Solana account batches can observe different slots; multi-slot totals carry a coverage limitation and do not claim one shared state slot. EVM quantities use a canonical block hash. API-based sources and reference prices have their own freshness semantics.

Live stacked bars show portfolio composition over time with stable asset colors. Filters apply to tables and charts together. Small allocations can be grouped under Others and expanded for inspection.

Press `s` to save a durable historical observation. The request refreshes all configured chains and wallets, captures the completed all-chain bar, and restores the selected collection scope. Press `t` to browse saved net worth, allocation and supported recent wallet activity. Snapshots survive restarts; live refreshes do not automatically create historical points.

| Key | Action |
| --- | --- |
| `Tab` / `Shift+Tab` | Change panel |
| `↑↓` / `j k` | Select rows |
| `Enter` | Inspect or expand the focused selection |
| `c` / `w` | Filter chain / wallet |
| `i` | Chain status and grouped issue details |
| `s` | Queue a historical snapshot; press again while waiting to cancel |
| `t` | Switch live / history |
| `r` | Refresh the active data view |
| `q` | Close an open status/legend window; otherwise quit |

[Full controls](docs/user/usage.md#controls) · [Historical storage](docs/user/history.md).

## CLI and agent use

```sh
crypto-portfolio-tui --help
crypto-portfolio-tui --config portfolio.toml --check-config
crypto-portfolio-tui --config portfolio.toml --once
crypto-portfolio-tui --config portfolio.toml --snapshot --label "Month end"
crypto-portfolio-tui --config portfolio.toml --historical
crypto-portfolio-tui --demo --preview
```

`--once` writes JSON, including source errors and available data. Decimal amounts are strings. Exit code `2` means incomplete coverage, accepted unpriced assets or upstream failures; parse the JSON even on that exit code. Setup errors return `1`. `--check-config` validates offline and returns a JSON chain/wallet-count summary; it checks syntax and settings, not provider availability. Historical-only mode reads local snapshots without network calls.

[Agent usage and output contracts](docs/user/cli.md) · [User guides](docs/user/README.md) · [Developer guides](docs/developer/README.md) · [Discovery index](llms.txt).

## Contribute

Human and agent contributions follow the same source boundaries and accounting checks. Start with [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md), then use the [architecture](docs/developer/architecture.md), [source map](docs/developer/source-layout.md), [scheduling contract](docs/developer/scheduling.md), and the relevant [chain call flow](docs/developer/network/README.md).

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Tests use local fixtures and mock services. Live RPC credentials are not needed for the test suite.

For live profiling with your own local configs, see the [benchmark guide](docs/developer/public-benchmarks.md) and [Solana runner](docs/developer/solana-benchmarks.md).

GitHub Actions checks formatting, Clippy, tests on Linux and macOS, Rust compatibility, coverage and dependencies. Version tags produce draft releases with platform archives and checksums. See [CI and releases](docs/developer/ci.md) for setup and local commands.

## License

[MIT](LICENSE). Dependencies retain their own licenses.
