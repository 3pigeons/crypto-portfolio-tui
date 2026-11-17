# Historical snapshots

[User guides](README.md) · [Usage](usage.md) · [CLI](cli.md)

Historical net worth uses explicit saved observations. Press `s` in the running TUI, or invoke `--snapshot` from another process. The live refresh chart remains a session view. Neither live refreshes nor switching modes creates a durable historical point.

## Capture and view

Capture the configured portfolio in a standalone process:

```sh
crypto-portfolio-tui --config portfolio.toml --snapshot
crypto-portfolio-tui --config portfolio.toml --snapshot --label "Month end"
```

In the running TUI, **`s`** requests a fresh full-portfolio observation. All configured chains and wallets are refreshed, including those paused by the live selection or while browsing an older historical observation.

Each chain must publish a validated all-wallet batch for this request. A refresh started before the request, or a wallet-only batch, cannot satisfy it. Completed chains wait while the others finish; failed reads retry through the normal cadence and keep the request queued. This prevents a fast chain from extending the wait indefinitely. Once all chains complete, the app freezes the latest all-chain bar for saving and restores the current live chain/wallet selection. Cancelling also restores that selection; already-started reads may still finish.

When ready, the saved USD value and timestamp match the latest live bar. Each source retains its own observation time and block/slot. Existing token-price gaps and coverage notices stay exactly as represented in that bar; the request does not wait indefinitely for unsupported assets to acquire prices. This workflow avoids capturing half-loaded startup portfolios without adding user-facing coverage modes.

The app shows a persistent waiting message, then writes the file in the background and confirms its path. Press **`s` again while waiting to cancel**. Once writing has begun, repeated presses report that a save is already running. Quitting cancels a request that is still waiting. Historical mode reloads the file when saving completes. Demo sessions cannot save synthetic observations, and standalone `--historical` remains read-only.

The command performs a fresh read using the same adapters as `--once`, saves one observation and exits. It works while the TUI is closed and can also be invoked from a shell or an external scheduler. There is no automatic snapshot schedule inside the tracker.

Files go to **`snapshots/` beside the selected config file**, independently of the shell's working directory when the config path is absolute. Use `--snapshots-dir /absolute/path` to choose another location. Each trigger prints a JSON receipt containing its saved path, priced USD net worth and partial flag.

```sh
crypto-portfolio-tui --config /home/me/portfolio.toml --snapshot \
  --snapshots-dir /home/me/portfolio-history --label "Weekly observation"

crypto-portfolio-tui --historical --snapshots-dir /home/me/portfolio-history
```

`--historical` opens the TUI directly from disk: it does not load wallet/RPC configuration, construct chain adapters or make network requests. `--config` can still select the default directory next to a config path; the config file itself need not exist for historical viewing. A terminal is required.

In the ordinary live TUI, press **`t`** to toggle historical/live mode. The live workers continue tracking the selected live collection scope while you browse history. The historical screen reads the same snapshot directory; live chain/wallet filters do not change its all-chain, all-wallet net-worth series. Mode switching preserves the live table selections and filters. In live sessions, historical mode also includes [supported recent wallet activity](coverage.md#recent-activity). At **140 × 34 or larger**, a right column contains its filters, list and selected transaction details; the left column stacks the timeline, allocation, saved observations and snapshot details. Compact allocation rows retain values and bars. On smaller screens, focusing activity shows the graph above its list; focusing allocation gives the allocation panel the available space. The feed remains recent regardless of the selected snapshot, and works even before the first snapshot is saved. Standalone `--historical` stays offline and does not add this network-backed column.

Historical controls:

| Key | Action |
| --- | --- |
| `←` / `→` | Previous/next snapshot, including while allocation or activity is focused |
| `↑` / `↓` / `j` / `k` | Browse the focused observation, allocation or transaction rows |
| `Tab` / `Shift+Tab` | Cycle observations → allocation → activity, forwards/backwards; offline history has two panels |
| `g` | Cycle allocation by asset → chain → wallet → protocol |
| `Enter` on Others or a child | Expand/collapse the small-holdings group |
| `Enter` in activity | Load selected transaction details if not already cached |
| `c` / `w` in activity | Cycle its chain/wallet filters, independently of saved observations |
| `PgUp` / `PgDn` | Scroll activity details; otherwise move ten rows in the focused panel |
| `Home` / `End` | First/last row in the focused panel |
| `r` | Refresh recent transactions when activity is focused; otherwise reload saved files |
| `s` in a live session | Refresh all configured wallets/chains and save the completed bar; press again while waiting to cancel |
| `t` | Return to live mode when opened from the live TUI |
| `q` | Quit |
| `Esc` | Return activity focus to observations; otherwise quit |

The view checks for external changes every five seconds while open. Unchanged files are not parsed again. Appended observations appear without restarting, the latest selection follows new points, and an explicitly selected older observation stays selected.

## Graph semantics

The main graph plots **priced USD net worth against actual UTC capture time**. Unequal gaps between triggers keep their real spacing. There is no daily resampling, historical price backfill or replay of transaction deltas. One point is sufficient to begin the chart; more points build a timeline that survives application restarts.

Every adjacent saved observation is joined by a cyan line so the trend remains readable. Yellow markers highlight **coverage changes** relative to the preceding observation: changed wallet/chain coverage, unpriced holding identities, failed sources or source coverage notes. The observations table shows only capture time and priced net worth; selected-snapshot details explain coverage changes. Changing prices, balances, block numbers or the elapsed age in an otherwise identical stale-source warning do not trigger a marker. The first point has no preceding coverage to compare.

The historical header and allocation summary use priced values without a persistent Partial badge. The selected point is white. Details show capture time, wallet/chain counts, unpriced holdings excluded from the value, unverified holdings, source errors and coverage notes. When coverage is unchanged, the final detail line shows chain cursors. Zero and negative net worth remain valid values. This presentation does not alter the recorded quality flags or imply that unsupported or unpriced positions have acquired values.

Each value uses the prices and acceptance/ignore policy recorded at capture. Later quote updates, wallet configuration edits or display filters do not recalculate old points. Changes include deposits, withdrawals, newly tracked wallets and changes in price coverage; this feature does not calculate cash-flow-adjusted investment returns. The selected-snapshot allocation panel below uses those same saved amounts. Snapshot comparison and return analytics remain separate future work.

Chains retain their independent state points. Capture time is when the saved observation is assembled, after collection; it does not assert that different chains or indexed API sources share a block or timestamp. Each file retains per-source observation times and chain cursors for inspection.

## Selected-snapshot allocation

The **ranked horizontal USD allocation** follows the selected observation, including older snapshots. In the combined live-session dashboard it sits below the timeline. Short panels use one row per group with inline bars, retaining asset/debt amounts, percentages and Others expansion. Smaller terminals focus allocation with `Tab`; `←`/`→` still changes the saved observation. Offline history retains its side-by-side timeline/allocation layout at 120 columns or more.

`g` cycles four groupings:

- **Asset:** tokens aggregate by exact chain/token identity across wallets and protocols. Matching symbols on different chains remain distinct.
- **Chain:** all accepted priced claims on each chain.
- **Wallet:** each chain/address pair, with its recorded label. Identical addresses on different chains remain distinct.
- **Protocol:** each protocol across chains/wallets; raw wallet/spot balances share the Wallet category.

Assets/claims and debt/deficits are reported separately. Bar lengths and percentages use total priced **assets/claims**, rather than subtracting debt from the denominator. This keeps percentages meaningful for leveraged and negative-equity portfolios. Larger panels show a debt column; the selected row's debt is also available in the allocation details.

Fully reconciled protocol components contribute their recorded underlying asset and debt values once. Their parent claim is not added a second time. Positions without a complete component breakdown remain named claims. Net-only records retain their signed equity with an explicit gross-exposure-unavailable notice; a negative net-only claim is shown as a deficit. Unpriced, unverified and ignored positions do not acquire invented allocations. Every grouping must reconcile to the saved net-worth total. The recorded net value stays exact; separately summed gross assets/debt allow at most $0.00000001 of Decimal arithmetic rounding. An inconsistent or unreadable holdings file shows allocation unavailable while its valid timeline observation remains visible.

Small groups are combined under **Others** when they are strictly below the threshold in both assets and debt. A material liability therefore remains visible even when its asset allocation is zero. The threshold follows `chart.others_below_percent` in the live TUI, with the usual 1% default in the standalone offline view. Zero disables grouping. Others expands inline with Enter, keeping its aggregate row and revealing individual children; the timeline and totals do not change. Children keep their individual colors. Colors derive from stable identities and survive sorting, selection, grouping changes and restarts; Others is gray.

Allocation uses the original snapshot's acceptance policy, values and source identities. It does not apply current quotes or make protocol queries.

## Files and portability

Snapshots are versioned JSON files in `snapshots/` beside your config, or the directory selected by `--snapshots-dir`. Back up or move that directory as ordinary files and pass its path when browsing on another installation. Live chart history and optional JSONL recordings are separate. Saved observations retain their original quantities, prices, policy and capture times.

For the file schema, atomic-write behavior and archive validation, see the [developer storage reference](../developer/history-storage.md).
