# CLI and automation

[User guides](README.md) · [Configuration](configuration.md)

Crypto Portfolio TUI is a Rust terminal application that fetches wallet assets and DeFi positions across chains. It also has headless JSON modes. There is no MCP server or separate hosted application API; use the CLI or Rust library. The executable/package name is `crypto-portfolio-tui`; the Rust library import is `crypto_portfolio_tui`.

## Use the tool

From a source checkout, substitute `cargo run --release --locked --` for the executable if it is not installed.

| Intent | Command | Network / persistence |
| --- | --- | --- |
| Discover flags | `crypto-portfolio-tui --help` | Offline |
| Validate configuration | `crypto-portfolio-tui --config portfolio.toml --check-config` | Offline; JSON chain/wallet counts; no writes |
| Inspect a demo frame | `crypto-portfolio-tui --demo --preview` | Offline; plain text; no terminal needed |
| Inspect sample JSON | `crypto-portfolio-tui --demo --once` | Offline; JSON |
| Fetch the current portfolio | `crypto-portfolio-tui --config portfolio.toml --once` | Live providers; JSON; no durable history write |
| Persist an observation | `crypto-portfolio-tui --config portfolio.toml --snapshot --label "Month end"` | Fresh live collection; writes a local snapshot |
| Record live updates | `crypto-portfolio-tui --config portfolio.toml --record portfolio.jsonl` | Live TUI; appends JSONL |
| Browse saved observations | `crypto-portfolio-tui --historical --snapshots-dir /path/to/archive` | Offline TUI; needs a terminal |

The default configuration is `portfolio.toml` in the current directory. Any filename is accepted through `--config`. Define each public address in one top-level `[[wallets]]` block with an explicit `chains` list; optional `[chains.<id>]` tables override defaults. Wallet assignments inside chain sections are not supported. Unknown fields/chain IDs and duplicate addresses within a chain are errors.

## Interpret results

| Mode | stdout | Exit status |
| --- | --- | --- |
| `--check-config` | `valid: true` and a `chains` object whose values contain `wallets` counts | `0` valid; `1` invalid/missing config; Clap argument errors use `2` |
| `--once` | Portfolio JSON including `priced_net_worth_usd`, `unpriced_positions`, `unverified_positions`, `partial`, `sources`, `errors`, `chains`, and `history` | `0` complete; `2` incomplete/unpriced/upstream errors; `1` setup error |
| `--snapshot` | JSON containing `saved`, `partial`, `net_worth_usd` on a successful save | `0` complete capture; `2` saved partial capture; `1` setup/collection/save failure |

Parse `--once` JSON even if its status is `2`. Keep its errors and missing coverage visible. `priced_net_worth_usd` totals the accepted priced subset; it is not proof that every claim was valued. Unverified assets excluded by policy do not alone imply a failed snapshot. Decimal values serialize as strings; use exact decimal arithmetic, not binary floating point. Diagnostic text is intended for people and may change; do not use substring matching as an API contract.

`--check-config` only checks local settings. Success does not establish provider availability, completeness of chain data or ownership of any address. It does not print RPC URLs, credentials or the wallet-address list.

One-shot live collection processes chain adapters sequentially; live TUI workers run independently. [Current request order and endpoints](../developer/network/README.md).

Live collection does not need an existing portfolio archive or local blockchain database. It reconstructs current positions from wallet configuration and provider reads. Session discovery caches, explicitly saved observations and recent-activity caches have different lifetimes; see [architecture and state](../developer/architecture.md).

## Local state and provider access

The user owns local config, historical observations and cache files. Do not overwrite them during contribution work. Use temporary directories for fixtures. Do not put API keys or personal wallet inventories into source examples. `--snapshot` and `--record` are explicit persistent actions; ordinary live refreshes do not write durable historical points.

Local execution still sends wallet-related queries to configured RPCs, protocol APIs and activity indexers. Price and token registries are separate services. Review the [per-chain flow docs](../developer/network/README.md) for actual provider dependence rather than describing the tool as anonymous or entirely offline.
