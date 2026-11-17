# Historical storage and validation

[Developer guides](README.md) · [User history guide](../user/history.md)

## Persistence and quality

One **versioned JSON file per trigger** contains:

- Unique observation ID, UTC observation time and optional label. In-app saves use the live bar timestamp; CLI captures use collection completion time.
- Exact Decimal USD net worth, partial flag and unpriced/unverified counts.
- Wallet count, per-chain state cursors and oldest/newest source observation times.
- Optional stable coverage identities for comparing unpriced holdings, wallets, failed sources and normalized coverage notes between observations.
- Complete normalized source snapshots: quantities, collateral/debt, prices, coverage notices and error details.

There is no copy of the rolling live chart or delta journal. Saved observations have no 3,600-point session retention limit. Existing `--once` JSON output and optional `--record` JSONL recordings remain separate; neither automatically populates the manual snapshot archive.

Writes create a private temporary file, sync its content, atomically publish the complete file under its unique name, remove the temporary link and sync the directory on Unix. Unix snapshot files use mode `0600`. Parallel triggers create distinct files rather than interleaving writes to a shared append log. The config is not copied into the archive.

The historical loader ignores unpublished temporary files. Invalid JSON, mismatched IDs, unsupported schema versions and files larger than 64 MiB are skipped with a visible warning. Valid neighboring observations remain available; a failed load does not create a zero-valued point. Saving an empty portfolio is rejected.

Snapshot exit codes:

- **0:** observation saved with complete priced coverage.
- **2:** observation saved, explicitly marked partial (for example, accepted holdings lack a price or some sources failed).
- **1:** collection/setup/disk error prevented successful capture; no successful receipt is emitted. A fatal head/adapter error follows the existing `--once` collection behavior.

Unverified/suspicious tokens are excluded by the existing policy and counted separately; their presence alone does not mark a snapshot partial. Failed/retained sources, missing configured chains and unpriced accepted claims do. Snapshot values are observations of available coverage, not promises of complete protocol support.

The archive schema is version **1**. Back up or move the directory as ordinary files, then pass its path with `--snapshots-dir` to view it on another installation. Schema upgrades must preserve old observations or explicitly migrate them; unsupported future versions are not guessed at.


## Code and validation

[Snapshot storage](../../src/snapshots/mod.rs) owns capture, atomic persistence and incremental archive reads. [Historical UI](../../src/ui/historical.rs) owns the timestamp-based graph and browsing state. [Allocation calculations](../../src/snapshots/allocation.rs) reconcile saved positions, and [the allocation panel](../../src/ui/historical/allocation.rs) renders grouping, colors and Others. [CLI](../../src/app/cli.rs) invokes fresh collection only for `--snapshot`; historical loading has no network dependency.

[Storage and rendering fixtures](../../tests/snapshots.rs) cover reloads, exact decimals, complete holdings, concurrent triggers, malformed/interrupted files, continuous priced-value lines, true elapsed-time spacing, zero/negative values and selection preservation. [CLI fixtures](../../tests/snapshot_cli.rs) launch separate processes against local mock RPC/API services to verify durable captures, directory defaults/overrides, partial exit codes, unchanged `--once` behavior, and failed captures without false zero observations.


[Coverage fixtures](../../tests/snapshot_coverage.rs) verify unchanged exclusions, same-count changes in unpriced identities, wallet/source changes, rendered coverage markers and compatibility with older files without rewriting their contents.


[Allocation fixtures](../../tests/historical_allocation.rs) cover reconciliation across all four groupings, protocol-component deduplication, asset identity, material liabilities, Others boundaries, net-only and negative claims, saved-file integrity, old-snapshot selection, rendered color stability, expansion and narrow-screen focus.


The allocation release also reopened the existing public GMX sample archive without RPC configuration, reconciled its seven held GM positions to the original $589,647.57 observation, and exercised asset/chain/wallet/protocol keyboard grouping. Wide and narrow layouts were inspected; the archive files were unchanged.


In-app capture uses a full-portfolio refresh ticket. Each configured chain must publish a validated all-wallet batch for that ticket; older in-flight or wallet-only publications do not count. Completed chains wait without polling while other chains finish. The application freezes the resulting live bar and its timestamp, restores the selected collection scope, and writes the file in the background. Cancellation restores scope without aborting started reads. Failed batches retain previous values and remain pending until a valid retry.

[Collection-scope fixtures](../../tests/collection_scope.rs) cover pause/resume, wallet request restriction, cached source retention, capture generations, cancellation, retries and restoration. [Pending-capture fixtures](../../tests/pending_snapshot.rs) cover bar consistency, incomplete startup, same-block recovery and existing unpriced coverage.

[Combined dashboard fixtures](../../tests/history_activity_layout.rs) cover simultaneous panels, independent snapshot/transaction selections, forward/reverse focus, graph visibility while browsing activity at narrow widths, resize preservation, empty archives and offline history. Activity collection and caching are documented in [network calls](network/README.md#recent-account-activity).

## Selected-observation loading

Allocation uses the original snapshot's acceptance policy, values and source identities. It does not apply current quotes or make protocol queries. New files include lightweight coverage identities, so the archive loads full holdings only for the selected observation and caches the result while unchanged. Older version-1 files without those identities are read once to derive them in memory, then cached; their stored bytes and valuations remain unchanged. A readable summary with unavailable full holdings uses aggregate coverage comparison and keeps its timeline point. No migration is required.
