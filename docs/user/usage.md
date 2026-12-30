# Using the tracker

[User guides](README.md) · [Configuration](configuration.md) · [Coverage](coverage.md) · [History](history.md) · [CLI](cli.md)

## Run

Requires Rust 1.94 or newer and a terminal. A width of 120 columns or more is recommended.

```sh
cargo run -- --demo
```

To install the executable from this checkout:

```sh
cargo install --path . --locked
crypto-portfolio-tui --demo
```

The demo is an offline fixture, visibly marked DEMO. To track your wallets:

```sh
cp portfolio.example.toml portfolio.toml
# Edit portfolio.toml: set wallet addresses, labels, RPC, and refresh interval.
cargo run --release -- --config portfolio.toml
```

Set `rpc_url_env = "SOLANA_RPC_URL"` under `[chains.solana]` to use that environment variable in place of the configured/default RPC URL. Use a provider that supports `getSlot`, `getMultipleAccounts`, and `getTokenAccountsByOwner` with `jsonParsed` for both token programs. LP and on-chain lending discovery also require filtered `getProgramAccounts` with `withContext` and `minContextSlot`. The public Solana RPC is a convenient default but may rate limit requests. `JUPITER_API_KEY` is optional: keyless Jupiter requests are paced at one every two seconds; requests with a key at one per second. No seed phrases, private keys, signing, or transactions are involved.

Other modes:

```sh
cargo run -- --demo --preview                     # One plain-text TUI frame
cargo run -- --config portfolio.toml --once        # One JSON snapshot
cargo run -- --config portfolio.toml --record portfolio.jsonl
```

`--once` emits source errors alongside retained/available data and returns exit code 2 for partial coverage, accepted assets without a price, or upstream failures. Unverified/suspicious tokens are counted separately and excluded by policy; they do not by themselves make the snapshot partial. Setup errors return exit code 1. Decimal amounts serialize as strings. `--record` appends aggregate snapshots after each chain refresh; it includes public wallet addresses, valuations, and the latest composition sample. Each line contains only the latest history sample rather than duplicating the whole rolling window. The live session chart is bounded to 3,600 observations and is not reloaded on restart. Explicit historical snapshots below have separate persistent storage.

## Historical net worth

Press **`s`** in the running TUI to refresh all configured chains and wallets and save the completed all-chain portfolio bar. This temporarily includes paused wallets, then restores your selected collection scope. The value and timestamp match the bar that is saved. The app confirms the file path on screen; tracking continues. Press `s` again while waiting to cancel. It uses the same snapshot directory as the CLI.

To collect a fresh observation from the command line, then browse saved net worth over time:

```sh
cargo run --release -- --config portfolio.toml --snapshot --label "Month end"
cargo run --release -- --config portfolio.toml --historical
```

Snapshots persist as individual JSON files in `snapshots/` beside the config and survive restarts. Override the location with `--snapshots-dir /path/to/archive` on capture and viewing commands. `--historical` reads the archive offline, without RPC configuration or network requests. In the live TUI, **`t`** switches between live and historical mode; externally captured snapshots appear within five seconds.

The historical graph shows all-chain **priced net worth** at actual UTC capture times. A continuous cyan line connects observations; yellow markers highlight changes in coverage, rather than repeatedly flagging the same exclusions. The selected snapshot’s details show unpriced holdings, unverified tokens, source errors and coverage notes. Use `←`/`→` to inspect saved points and `r` to reload. A horizontal allocation panel follows the selected snapshot; `g` switches asset/chain/wallet/protocol grouping, `Tab` focuses the panel, and Enter expands Others. Debt is shown separately. In live sessions, wide terminals show the timeline, allocation and saved observations on the left, with recent activity on the right. Smaller terminals switch panels with Tab; focusing activity keeps the graph above its list. Standalone offline history retains the timeline/allocation layout. Live refreshes do not save historical points. [Storage, controls and quality semantics](history.md).

## Controls

| Key | Action |
| --- | --- |
| `c` | Select the chain to display and refresh, including all chains |
| `i` | Open/close chain status and grouped issue details; opens on an affected chain |
| `w` | Select the wallet to display and refresh, including all wallets |
| `h` | Reveal or hide unverified/suspicious tokens, unpriced tokens, dust, and ignored balances |
| `Enter` on graph | Open graph and full legend side by side; Enter on Others expands/collapses it; Esc closes |
| `Enter` on a position | Toggle focus between the selected row and its details |
| `Tab`, `Shift+Tab` | Return from focused details, or cycle wallet assets → graph → protocol positions |
| `↑` / `↓`, `j` / `k` | Scroll focused details, select a table row, or open and browse the graph legend |
| `PgUp` / `PgDn` | Scroll selected position details, including additional collateral/debt legs |
| `r` | Refresh the selected chain/wallet scope; reload files in historical mode |
| `t` | Toggle live and persistent historical net worth |
| `s` | Save the latest readings for all wallets. If readings are missing, the save waits for them. Press again to cancel. |
| `q`, `Esc` | Close an open status or legend window. Esc also returns from focused details or activity. Otherwise quit. |
| `Ctrl-C` | Quit from any view |

Chain and wallet selection changes collection, tables, view subtotal, chart, and legend together. With all chains/all wallets selected, everything refreshes. Selecting a chain pauses other chains; selecting a wallet limits discovery and balances to that address on the selected chain, or across its configured chains when the chain selection is all. Paused chains make no new head polls or portfolio requests. Requests already started may finish.

Switching selection immediately shows cached holdings and requests a refresh of the new scope. Discovery state and metadata are retained for later visits. The headline continues to include cached holdings from outside the scope and says **includes paused data**; status marks paused chains, and source details retain the original fetched time. Press `r` to refresh only the selected scope. Returning to all resumes every configured chain and wallet. Historical bars use the wallet contributions recorded at each refresh, preserving their original values and asset colors when switching filters.

The selected position’s details start with its USD value, balance or collateral and debt, and source freshness. Wide terminals show the balance and source side by side. Narrow terminals stack them. Press `Enter` on a row to bring its balance, quote and source into focus. Use `↑` and `↓` to scroll through the accounting notes, full IDs and exact source times. The selected name and USD value stay at the top. Press `Enter` again, `Esc`, `Tab`, or `Shift+Tab` to return to the row. From the table, `PgDn` opens the notes and `PgUp` scrolls back to the summary.

The realtime header uses three content rows regardless of the number of chains. Its status strip shows green `●` for current, yellow `↻` for refreshing, red `!` for failed/stale, gray `…` for an initial wait, and gray `‖` for paused chains. Small terminals show `+N` for chips that do not fit. Select a chain with `c` to replace the strip with that chain’s data age and refresh status. Press `i` for the scrollable all-chain table; `↑↓`/`jk` selects a chain, `PgUp/PgDn` scrolls its errors and coverage notes, and `i`, `Esc` or `q` closes the panel. The table shows how old the published balances are and when the next refresh or retry is due. A fresh head can appear before any balances have loaded. Opening the panel preserves filters and table selections and makes no network requests. Current refers to refresh health; the separate unpriced/coverage indicators still apply. Monad’s known native-staking limit appears under Coverage (partial) when you select Monad, without adding issue counts or taking focus from actual failures. Totals and saved snapshots retain their partial coverage flags.

Known Solana support limits also appear under **Coverage (partial)** instead of recurring issue reports: unsupported Kamino sections, excluded farm rewards and supported LP accounting exclusions. Repeated notes across wallets/positions are shown once per chain. Stale indexer data, unpriced underlying assets, unsupported current share conversions and collection failures remain issues. Source notices, partial totals, JSON and saved snapshots retain the original coverage information.

The focused panel has a cyan border. Graph focus shows chart controls in the details panel. `Tab`/`Shift+Tab` also closes an open full legend and moves to the next/previous panel, preserving table selections.

## Recent activity

Recent account activity for configured **Solana, Thru betanet, Hyperliquid Core, Monad, Ethereum, Avalanche C-Chain and BSC** wallets shares the historical page. **`t`** toggles live/history. **`Tab` / `Shift+Tab`** cycles observations, allocation and activity. **`Esc`** while activity is focused returns focus to observations. The feed stays recent when selecting older snapshots; it is independent of portfolio performance calculations. **`c`** filters chains, **`w`** filters wallets, **`↑`/`↓`** selects a transaction, **`Enter`** loads details, **`PgUp`/`PgDn`** scrolls details, and **`r`** refreshes activity without requesting a portfolio refresh.

The default is the **latest 10 entries per wallet per chain**, including failed transactions and incoming or other account references; no signer-only filter is applied. Rows sort newest timestamp first across all chains and wallets, with chain and wallet as tie-breakers. Entries without timestamps follow dated entries, ordered by chain/wallet and descending execution slot. Core ledger events without blocks use their recorded timestamps. Solana shows execution time when available; Thru shows the actual slot because its list response has no block timestamp. A Solana address lookup covers transactions referencing the configured wallet address, so incoming SPL transfers that reference only its token accounts may be absent.

```toml
[activity]
transactions_per_wallet = 10 # Per chain/wallet; 1–500, no time window
```

Activity loads when you enter history from a live session or refresh the activity panel. It stays recent when you select an older portfolio snapshot. Arbitrum, Base, Robinhood and Lighter have no recent-activity reader. Standalone offline history does not query transactions.

## Live chart and Others

The right panel shows stacked USD composition over time. Each successful refresh adds a bar at the right and shifts older bars left. Visible bars share one USD axis; they are not normalized to percentages. Negative protocol equity appears below zero. The selected chain and wallet filters apply to the chart and its Others group. Tiny bands are approximate at terminal resolution; the table and header retain exact values.

Wallet segments are keyed by chain and mint, so SOL in two Solana wallets shares one segment. Protocol positions with no underlying mint breakdown appear as separate net-equity segments. Colors and stack order are allocated on first appearance and retained for the entire session, including when an asset disappears and later returns. The legend and asset markers in both tables use the same colors. New assets receive new colors; they do not recolor existing assets or clear older history. The inline legend lists up to eight series actually visible in the plotted window, reserving room for Others when present. Focus the graph with `Tab` and press `Enter` to open a comparison view with the full scrollable legend on the left and a larger graph on the right. The graph keeps the same history window, color assignments, and Others grouping. The legend includes every nonzero series in that window, complete labels, matching colors, and latest USD values. Select a row to read its complete name in the details panel on narrow terminals. Series present only in older visible bars are marked `history only`; series smaller than the chart’s pixel resolution remain accessible here. The full legend follows the same Others grouping and keeps a stable color order. Press `Esc` or `q` to return to the unchanged table selection. Enter on ordinary rows also closes the comparison; Enter on Others or its children expands/collapses that group. When grouping is disabled, dust too small for a colored slice stays in the USD total without a legend entry.

By default, assets worth strictly less than 1% of the total priced net worth are combined into a fixed gray **Others** band. The comparison happens after combining the same chain/mint across wallets, separately for each refresh. Assets at exactly 1% keep their individual band. Assets retain their assigned colors when they move into or out of Others. Grouping affects only the chart: wallet rows, net worth, and recorded per-asset history remain intact. Positive and negative groups remain separate to preserve both sides of the USD axis; the threshold uses the absolute net worth, with grouping skipped at zero net worth. Unpriced or excluded assets never enter Others.

In the comparison view, select **Others** and press `Enter` to expand its latest-bar constituents inline, sorted by absolute USD value. Press Enter on the group or one of its children to collapse it. Children retain their original asset colors; the chart keeps its gray Others band and does not change while browsing. The group total remains visible above the legend while you inspect its children. Wide terminals show USD, percentage of the absolute portfolio net worth, and percentage of that Others group in columns; narrow terminals show the percentages in the selected row's details. Values come from the exact stored refresh used by the latest bar, with no extra network requests. Positive and negative Others expand independently. A group present only in older visible bars is marked `history only` and has no latest-bar children.

```toml
[chart]
others_below_percent = "1.0" # 0 disables grouping; allowed range 0–100
```

Missing prices and indexing/staleness notices allow a bar of the known priced subtotal; the chart header labels the latest subtotal as partial. This keeps wallet composition visible while Kamino is unindexed. A failed refresh retains the previous snapshot and adds no bar. Unpriced, unverified, and ignored balances do not contribute to the bar. Changes in price coverage can therefore change the subtotal. Each saved history sample retains its partial flag; repeated warning marks are not drawn beneath the bars. The chart is a valuation history, not trading PnL: deposits, withdrawals, and newly priced assets can all change it.

## Spam tokens and prices

Token names and symbols are not identity. Only mint addresses are used for balances, prices, and filtering. There is no metadata crawl or arbitrary DEX price lookup for every airdropped token.

At the initial startup refresh, the Solana adapter loads Jupiter's verified token registry (`/tokens/v2/tag?query=verified`) once into shared session memory. Every wallet uses that same snapshot. There is no registry timer or periodic refresh; `r` also leaves the registry unchanged. Restart the application to load an updated list. HTTP attempts have bounded retries during the initial load. If loading fails, that failure stays visible for the session and ordinary wallet tokens remain unverified; restart to retry. Native SOL and explicit manual allowances can still be priced. The demo never loads a registry or contacts Jupiter.

Accepted wallet tokens are native SOL, mints in the startup verified set without an `audit.isSus` field, and mints explicitly listed in `allow`. The presence of `isSus` is treated as suspicious even when its value is false, following Jupiter's documented convention. Unknown and suspicious mints are excluded from wallet net worth and hidden by default. Verification is a filtering policy, not a guarantee of value or liquidity.

Balances and prices continue to refresh on the configured slot schedule. The adapter unions accepted, non-ignored wallet mints, accepted protocol underlying mints, and all protocol liability mints, then requests Jupiter Price V3 in batches of at most 50. It never sends all spam mints or prices the entire registry. Registry market-price fields are not used: fresh prices are fetched separately on every refresh, overlapping the coherent balance read where mint identities are already known. A quote must be positive and within `max_price_age_slots` (default 3,000). This quote-age allowance is independent of `refresh_every_slots`: increasing it accepts older prices without slowing balance reads or price requests. Its `blockId` is compared with RPC `getSlot`, never with produced-block height. Up to 32 future slots are tolerated for provider commitment differences. Stale, missing, invalid, or out-of-range quotes remain unpriced. Kamino continues to value its own lending/Multiply positions independently.

The default display filter also hides accepted tokens without prices and balances worth less than $1. The header separates unpriced accepted assets from excluded unverified assets and counts hidden positions. `h` exposes them; selecting a row shows its source account, full mint, trust classification, exact balance, startup registry information, and price slot. Multiple token accounts for the same wallet and mint are aggregated; JSON snapshots retain every contributing address in `accounts`.

```toml
[tokens]
min_display_usd = "1.00"
ignore = []   # Add spam mint addresses: excluded from wallet net worth.
include = []  # Add mint addresses to always display, even if unpriced/dust.
allow = []    # Explicitly permit pricing outside the verified set or despite a suspicious flag.
```

Dust filtering affects display only. `include` changes visibility, while `allow` changes price eligibility; neither invents a price. `ignore` takes precedence over both for wallet assets and recognized LP receipts; it never hides protocol debt or changes protocol collateral. An ignored JupLend Earn receipt excludes that Earn position; ignoring a Borrow receipt cannot exclude its collateral or liability. Ignoring an LP receipt mint excludes that whole LP position; ignoring an ordinary underlying wallet mint does not remove that mint from a protocol position. For example, a legitimate unverified token can be put in `allow` for pricing and `include` to keep it visible below the display threshold. No metadata or search API call is issued for each unknown airdrop.

```toml
[chains.solana.jupiter]
api_key_env = "JUPITER_API_KEY"
max_price_age_slots = 3000
nav_fallback = true
```
