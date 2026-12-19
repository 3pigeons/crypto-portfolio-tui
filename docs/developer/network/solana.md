# Solana network calls

[Network overview](README.md) · Current request flow, 2026-11-07.

## Endpoints

| Service | HTTP method | URL | Calls |
| --- | --- | --- | --- |
| Solana RPC | `POST` | `https://api.mainnet-beta.solana.com` | Head polling, wallet/position discovery, account snapshots and on-demand activity. This is the endpoint in the local `portfolio.toml`; `chains.solana.rpc_url` or the environment variable selected by `rpc_url_env` can replace it. |
| Jupiter token registry | `GET` | `https://api.jup.ag/tokens/v2/tag?query=verified` | Once per process session; token verification/suspicion metadata. |
| Jupiter prices | `GET` | `https://api.jup.ag/price/v3?ids={comma-separated-mints}` | Each refresh; chunks of at most 50 mints. Additional final-state mints use the same endpoint. |
| Kamino portfolio | `GET` | `https://api.kamino.finance/portfolio/{wallet}` | Each refresh, one request per wallet when `kamino = true`; indexed lending, borrowing and Multiply positions. |

Orca, Raydium, Meteora, PumpSwap, Project0, Save, JupLend, native stake, Kamino Liquidity and Jupiter staking use the **same Solana RPC URL**. They have no separate HTTP balance endpoints in this flow. Program addresses and filters are request parameters to that RPC.

All RPC methods below use HTTP `POST` to the Solana RPC URL above, with a JSON-RPC body containing `method` and `params`:

| JSON-RPC method | Parameters | When |
| --- | --- | --- |
| `getSlot` | `[{"commitment": configured}]` | Initial/periodic head polling; after account and price reads when quote freshness needs checking. |
| `getTokenAccountsByOwner` | `[wallet, {"programId": SPL_TOKEN_OR_TOKEN_2022}, options]` | Two operations per wallet each refresh. Protocol/NAV discovery uses `jsonParsed`; the wallet-only path uses address-only slices. Options include commitment and `minContextSlot`. |
| `getProgramAccounts` | `[program, options]` | Filtered position ownership or receipt-directory discovery. Options include filters, commitment, `minContextSlot`, `withContext: true` and optional `dataSlice`. Program-specific filters are listed below. |
| [`getMultipleAccounts`](https://solana.com/docs/rpc/http/getmultipleaccounts) | `[[account addresses], options]` | Preliminary dependency reads and the separate final snapshot. At most 100 accounts per operation; options include `jsonParsed`, commitment and `minContextSlot`. |
| `getSignaturesForAddress` | `[wallet, {"limit": N, "commitment": configured}]` | On-demand recent activity only: opening history or refreshing activity. No startup request. |
| `getTransaction` | `[signature, {"encoding":"jsonParsed", "commitment": configured, "maxSupportedTransactionVersion":1}]` | On-demand transaction details only, on Enter. No startup request. |

For a final snapshot above 100 accounts, the reader can send a JSON-RPC array of `getMultipleAccounts` operations to the same RPC URL. A rejected or throttled array falls back to individually validated POST requests. The fallback sends one related read group through per-request adaptive admission. A bounded burst overlaps ready members, then starts wait for interval replenishment within the configured RPC capacity.

Jupiter uses an optional `x-api-key` header from the configured environment variable, normally `JUPITER_API_KEY`. Registry and price HTTP attempts share the adaptive origin controller and an adapter concurrency ceiling of four. Credentials do not select a hardcoded sending rate. Price chunks are sequential within each price call. Kamino wallet requests run up to four at a time. Both services can overlap Solana RPC work.

## First startup: actual order

```text
Solana worker starts
    |
    +---- Jupiter verified registry (session bootstrap) ----------+
    |                                                            |
    +---- RPC getSlot                                            |
               |                                                 |
               +---- Kamino portfolio API per wallet [K]         |
               |                                                 |
               +---- On-chain discovery (expanded below) --------+
                                                                 |
                                                        WAIT for both
                                                                 |
                                     +---------------------------+
                                     |
                                     +---- FINAL account snapshot ----+
                                     |     getMultipleAccounts        |
                                     +---- Jupiter anticipated prices +
                                                                      |
                                                             WAIT for both
                                                                      |
                                                         Parse/validate state
                                                                      |
                                                     Additional Jupiter prices
                                                           (only if needed)
                                                                      |
                                                        RPC getSlot, if priced
                                                                      |
                                                         Compute USD values
                                                                      |
                                                       WAIT for Kamino [K]
                                                                      |
                                                        Publish chain update
```

Discovery, with current await boundaries (an arrow is an implementation wait, not necessarily an unavoidable data dependency):

```text
                         Initial getSlot completed
                                     |
                 +-------------------+-------------------+
                 |                                       |
                 v                                       v
       TOKEN / RECEIPT PROBES                      OWNER SCANS
       getTokenAccountsByOwner                     getProgramAccounts:
       SPL Token + Token-2022                      - Meteora DLMM
       up to 4 concurrently                        - Project0
                 |                                 - Native stake
                 v                                 - Save obligations
       GMA: unparsed token accounts                - Kamino farm users
       (only if needed)                            One serialized queue
                 |                                       |
                 v                                       |
       Combined GMA chunks:                              |
       - held mints + wallets                            |
       - NFT positions / bundles                         |
       - JupLend NFT metadata                            |
       - known NAV pool accounts                         |
       - derived JUP staking accounts                    |
                 |                                       |
                 v                                       |
       GMA: remaining PumpSwap                           |
       mint-authority probes                             |
       (only if needed)                                  |
                 |                                       |
                 +-------------------+-------------------+
                                     |
                               WAIT for both
                                     |
             +-----------------------+-----------------------+
             |                       |                       |
             v                       v                       v
       LP COMPLETION           LENDING COMPLETION     RECEIPT COMPLETION
             |                       |                       |
         +---+---+                   v                   +---+---+
         |       |             JupLend Earn GPA          |       |
         v       v             directory, if needed      v       v
      Raydium  Orca                  |                Save GPA Farm GMA
      GPA      bundle GMA            v                directory state
         |       |             JupLend Borrow GPA        |       |
         +---+---+             for hinted receipts       +---+---+
             |                       |                       |
       WAIT for both                 |                 WAIT for both
             |                       |                       |
             |                       |                       v
             |                       |                 Kamino strategy
             |                       |                 GPA directory
             |                       |                 (if needed)
             |                       |                       |
             +-----------------------+-----------------------+
                                     |
                              WAIT for all three
                                     |
                                     v
                         Shared GMA dependency rounds
                         Deduplicate missing account keys
                         Continue until dependencies resolve
                                     |
                                     v
                         Complete final snapshot inventory
```

GMA means `getMultipleAccounts`; GPA means `getProgramAccounts`. Every GPA in this graph uses the **same serialized scan queue**, including calls from concurrent branches. GMA chunks can overlap each other and GPA work within the shared RPC request budget. The token/probe branch does not wait for owner scans until the first explicit join. Optional/empty stages make no request.

Within a phase, independent chunks/jobs can overlap, subject to the shared RPC budget. Phases depend on identities from earlier reads; they are not all launched at once. Disabled protocols, empty candidate sets and warm directories skip their associated calls. With all on-chain protocol features disabled, wallet-only discovery uses address-only token queries and bypasses the protocol phases.

The Kamino branch does not delay on-chain discovery or pricing. However, `refresh_sources` joins the branches before returning to the chain worker, so a slow Kamino response can still delay the completed chain update. Its indexed state is **not** represented as sharing slot S with the RPC sources. A failed on-chain pipeline rejects that refresh rather than publishing discovered assets incrementally.

See [refresh orchestration](../../../src/chains/solana/refresh.rs), [inventory orchestration](../../../src/chains/solana/discovery.rs) and [LP discovery](../../../src/chains/solana/protocols/lp/discovery.rs).

## Flow implementation map

Dependency execution and endpoint admission use [shared scheduling](../scheduling.md). The tasks below declare chain-specific work and state validation.

These are the production TUI entry points. The direct `wallets`, `wallets_and_liquidity` and `onchain_sources` helpers are separate entry points; they do not individually perform the complete registry/price/Kamino orchestration above.

| Flow stage | Function / file | Waits and parallel branches |
| --- | --- | --- |
| Start chain worker | `chain_worker` / `run_refresh_loop` in [worker.rs](../../../src/tracker/worker.rs) | Session bootstrap overlaps head polling. A due head starts one refresh; the worker awaits it before polling again. |
| Join Solana sources | `refresh_sources` in [refresh.rs](../../../src/chains/solana/refresh.rs) | On-chain collection and Kamino portfolio API run together; return only after both finish. |
| On-chain orchestration | `refresh_onchain` in [refresh.rs](../../../src/chains/solana/refresh.rs) | Registry bootstrap overlaps inventory discovery. Both must finish before final snapshot and anticipated prices start together. |
| Token discovery | `discover_token_inventory` in [discovery.rs](../../../src/chains/solana/discovery.rs) | SPL/Token-2022 requests run up to four at once; unparsed-account fallback waits for all token replies. |
| Combined preliminary account reads | `probe_receipt_inventory` in [LP discovery](../../../src/chains/solana/protocols/lp/discovery.rs) | Uses token identities to combine mints, wallets and derivable probes. Remaining PumpSwap authority reads wait for mint responses. Runs alongside owner scans. |
| Owner discovery | `scan_owner_positions` in [owners.rs](../../../src/chains/solana/discovery/owners.rs) | Wallet filters need no token identities. Jobs are scheduled together, but all actual GPA requests use the shared serialized scan queue. |
| Discovery joins | `discover_refresh_inventory` in [discovery.rs](../../../src/chains/solana/discovery.rs) | Waits for probes and owners, then runs LP, lending and receipt completion together. Joins all three before shared dependency resolution. |
| LP completion | `finish_receipt_inventory` in [LP discovery](../../../src/chains/solana/protocols/lp/discovery.rs) | Raydium candidate scans overlap occupied Orca bundle account reads. |
| Lending completion | `discover_lending` in [lending/discovery.rs](../../../src/chains/solana/protocols/lending/discovery.rs) | Earn directory lookup precedes hinted Borrow scans. Project0 ownership already came from owner discovery. |
| Receipt completion | `discover_receipt_positions` in [positions/mod.rs](../../../src/chains/solana/protocols/positions/mod.rs) | Save directory lookup overlaps farm-state reads. Strategy receipt lookup follows their join. |
| Missing dependencies | `resolve_refresh_dependencies` in [discovery.rs](../../../src/chains/solana/discovery.rs) | Each round unions keys across protocols; chunks overlap within a round. The next round waits for the preceding responses. Clock is retained for the final read only. |
| Account-read batching | `discover_read` in [LP discovery](../../../src/chains/solana/protocols/lp/discovery.rs) | Up to four 100-account discovery chunks concurrently; empty sets send no request. |
| Final account snapshot | `account_snapshot` in [snapshot.rs](../../../src/chains/solana/snapshot.rs) | Runs alongside anticipated prices. Requires one common observed slot across chunks; retry/fallback behavior is described below. |
| Prices and valuation | `prices` in [jupiter.rs](../../../src/chains/solana/jupiter.rs); `refresh_onchain` / `value_refresh` in [refresh.rs](../../../src/chains/solana/refresh.rs) | Price chunks are sequential within a call. After the snapshot/price join, parse accounts, request additional mints if needed, fetch the freshness slot, then value sources locally. |

The first join also raises the discovery lower bound to the maximum observed slot from the owner and probe branches. The second join does the same across LP/lending/receipt completion. Branch-local discovery accounts are merged as hints; final quantities always come from the later account snapshot.

## Discovery calls by protocol

These are operations at the configured RPC endpoint. Program IDs are the on-chain destinations/filters, not separate network hosts. Deployment constants and account layouts live in the linked source files.

| Protocol / asset family | Discovery request and dependency | Frequency / source |
| --- | --- | --- |
| Raw wallet tokens | `getTokenAccountsByOwner(owner, programId)` for SPL Token and Token-2022, `jsonParsed`, commitment and `minContextSlot`. Parsed discovery is reused for identities; final quantities are reread. | Two operations per wallet per refresh; [token inventory](../../../src/chains/solana/discovery.rs). |
| PumpSwap | Held mint accounts identify candidate mint authorities. Derived/probed authority account reads use `getMultipleAccounts`; validate actual pool and receipt identity. | Conditional each refresh; no HTTP pool indexer or catalog-wide scan; [LP discovery](../../../src/chains/solana/protocols/lp/discovery.rs). |
| Orca / immutable Orca | Derive position and bundle PDAs from held NFT mints locally → shared mint/wallet `getMultipleAccounts`; occupied bundle slots produce another derived-key batch. | Conditional each refresh; [LP discovery](../../../src/chains/solana/protocols/lp/discovery.rs). |
| Raydium CLMM / Meteora DAMM | Derive position PDAs from NFT receipts → shared mint/wallet/probe `getMultipleAccounts`. | Conditional each refresh; [LP discovery](../../../src/chains/solana/protocols/lp/discovery.rs). |
| Raydium CPMM / AMM | Mint-authority hints identify candidate LP mints → `getProgramAccounts` filtered by receipt mint and pool layout. | Per candidate LP, not every token; [LP discovery](../../../src/chains/solana/protocols/lp/discovery.rs). |
| Meteora DLMM | `getProgramAccounts` on DLMM, `PositionV2` discriminator + owner at offset 40. | Per wallet each enabled refresh; [owner discovery](../../../src/chains/solana/discovery/owners.rs). |
| JupLend Earn | Mint-authority hint identifies candidate receipt → `getProgramAccounts` on Earn with `Lending` discriminator and a 32-byte receipt-mint slice at offset 40. | Lazy session address directory; reload on an unknown candidate receipt; [bootstrap](../../../src/chains/solana/bootstrap.rs). |
| JupLend Borrow | Borrow metadata PDAs join the shared mint/wallet/NFT candidate batch. Valid hints → `getProgramAccounts` on Borrow with `Position` discriminator and receipt mint at offset 14. | Per candidate receipt each refresh; [lending discovery](../../../src/chains/solana/protocols/lending/discovery.rs). |
| Project0 / marginfi | `getProgramAccounts` with `MarginfiAccount` discriminator and wallet authority at offset 40. | Per wallet each enabled refresh, starting alongside token discovery; [owner discovery](../../../src/chains/solana/discovery/owners.rs). |
| Native stake | `getProgramAccounts` on Stake program, size 200 and withdrawal authority at offset 44. | Per wallet each enabled refresh; [owner discovery](../../../src/chains/solana/discovery/owners.rs). |
| Jupiter JUP staking | Derive escrow address from wallet locally. Escrow, lock/withdrawal dependencies enter account batches; no ownership program scan. | Each refresh; [staking layouts/PDA](../../../src/chains/solana/protocols/positions/jup_staking.rs). |
| Save obligations | `getProgramAccounts` on Save, size 1,300 and wallet owner at offset 42. | Per wallet each enabled refresh; [owner discovery](../../../src/chains/solana/discovery/owners.rs). |
| Save unpledged receipts | `getProgramAccounts` on Save reserves, size 619 + version filter, requesting only the receipt mint slice at offset 227. Match held receipts locally. | Lazy session directory for held tokens; reused for recognized receipts and already checked misses. A newly seen unmatched mint triggers a reload; [position discovery](../../../src/chains/solana/protocols/positions/mod.rs). |
| Kamino Liquidity farms | `getProgramAccounts` on Farms, `UserState` discriminator + wallet at offset 48 → `getMultipleAccounts` for farms with nonzero active/pending principal. Zero-principal users add no farm dependencies. | Per wallet each enabled refresh; [position discovery](../../../src/chains/solana/protocols/positions/mod.rs). |
| Kamino Liquidity strategies | Candidate held/farm receipts → `getProgramAccounts` with `WhirlpoolStrategy` discriminator and a 32-byte receipt-mint slice at offset 720. | Lazy session address directory; reload on an unknown candidate receipt; [bootstrap](../../../src/chains/solana/bootstrap.rs). |
| Staking token / receipt NAV | Recognize supported accounts/mint authorities locally → resolve stake-pool/Infinity/underlying account dependencies in shared account reads. No separate price API; use final-slot conversion and a fresh underlying quote. | Each refresh when enabled and relevant; [NAV plans](../../../src/chains/solana/nav.rs). |
| Kamino lending / Multiply | Separate `GET /portfolio/{wallet}` to Kamino; no corresponding lending position RPC discovery in this source. | Every enabled refresh; [indexed Kamino reader](../../../src/chains/solana/protocols/kamino.rs). |

Owner-scanned positions are collected in [owner discovery](../../../src/chains/solana/discovery/owners.rs), separate from receipt-dependent completion. Known held-token NAV pool identities and derivable staking/NFT metadata join the mint/wallet discovery batch. After position identities are known, the dependency resolver deduplicates keys across wallets/protocols. Pools, vault token accounts, ticks/bin arrays, lending reserves/banks/configuration, mints, farms, NAV state and the Clock sysvar enter the shared inventory. Missing discovery dependencies are fetched in `getMultipleAccounts` chunks of at most 100, up to four chunk jobs at a time, for at most 70 dependency rounds. Clock remains a required final-snapshot key but is not fetched during preliminary discovery: no discovery decoder consumes its data.

The relevant Solana program addresses are in [LP constants](../../../src/chains/solana/protocols/lp/accounts.rs), [JupLend](../../../src/chains/solana/protocols/lending/juplend.rs), [Project0](../../../src/chains/solana/protocols/lending/project0.rs), [Save](../../../src/chains/solana/protocols/positions/save.rs), [stake](../../../src/chains/solana/protocols/positions/stake.rs), [JUP staking](../../../src/chains/solana/protocols/positions/jup_staking.rs) and [Kamino Liquidity](../../../src/chains/solana/protocols/positions/kamino_liquidity.rs).

## Final snapshot, batching and safety calls

Discovery reads have a minimum context slot but can come from different slots. They supply identities/dependencies only. Displayed on-chain quantities come from the **separate final read**:

1. Deduplicate the complete account list, including all configured wallets and supported protocol dependencies.
2. With at most 100 accounts, send one `getMultipleAccounts` operation.
3. Above 100, divide into chunks of 100. Try one HTTP JSON-RPC array containing all chunk operations when batching is enabled for the session. Validate response IDs and lengths. The server can execute the chunk operations at different slots.
4. Validate each returned chunk against the completed discovery lower bound, expected account count and JSON-RPC ID. Retain each successful chunk once in original account order. Chunks may report different slots; there is no alignment loop, repeated successful read, or candidate-bank cache. The combined result records the minimum and maximum observed slots. It has a shared context slot only when every returned slot happens to agree.
5. Explicit array-format rejections select individual requests for the session. The first rate limit on the entire array also switches to individual requests. A complete, validated fallback snapshot confirms that choice for the session. Individual requests honor the shared provider cooldown and retry failed members independently. Minimum-context-slot errors leave only those chunks pending, with up to four account-read attempts. Completed chunks are retained. A permanent error, invalid response or exhausted retry fails the collection without partial publication.
6. Validate final-state program owners, receipt ownership, account layouts, dependencies and Clock slot. These checks operate on the retrieved accounts, not one extra RPC call per check. Missing/inconsistent dependencies fail the refresh.
7. Fetch extra price identities if the final state introduces any not previously attempted, then use `getSlot` to assess Jupiter price `blockId` freshness. This checks slots, not produced-block height. Price age configuration is independent of refresh cadence.

The standard [`getMultipleAccounts` configuration](https://solana.com/docs/rpc/http/getmultipleaccounts) limits each call to 100 accounts and provides `minContextSlot`, a lower bound rather than an exact-slot selector. Independent chunks can observe different banks. This is a known consistency limitation: cross-account balances and DeFi values are not an atomic chain snapshot. It appears under coverage in the status panel, rather than as a refresh error. Multi-slot on-chain sources have `state_cursor: null`, freshness text describes the observed range, and the chain does not claim a shared `snapshot_cursor`. Their scheduling cursor is the latest observed slot. A single-slot result can still report that actual common point.

See [snapshot implementation](../../../src/chains/solana/snapshot.rs). Final-state account, ownership and dependency validation remain required. The Clock account must lie within the observed account range. Kamino indexed lending/Multiply has separate API timestamps/slots and notices.

## Scheduling, retries and session reuse

- Every RPC branch shares the configured concurrency/cooldown budget (default `max_in_flight = 32`) and the shared HTTP origin budget (an initial four-response allowance bounded by a ceiling of 32, initial 100 ms start spacing that healthy replies gradually reduce). Public RPC methods start with four in-flight responses and learn separate sending intervals and concurrency allowances, while sharing the adaptive origin-wide allowance, cooldown and physical ceiling. All admission policies apply to every attempt.
- `getProgramAccounts` scans share an exclusive operation lane; their rate is learned by the same HTTP controller as other calls. A waiting scan does not occupy an account-read permit. Snapshot members use bounded bursts and per-request admission without response-order barriers. No separate scan-rate window is configured.
- Shared HTTP transport permits up to three attempts for ordinary transient failures and eight overload responses, with exponential backoff and gradual rate recovery. Solana RPC JSON 429 responses impose shared cooldowns, and minimum-context-slot errors (-32016) retry without weakening the lower bound; the outer RPC path is bounded to four iterations. Missing minimum-context-slot replies have a separate four-attempt bound. Rate limiting therefore changes both counts and wall time.
- The Jupiter verified registry, including a failed load, stays fixed until restart. There is no six-hour refresh and manual refresh does not reload it.
- JupLend Earn, Save reserve and Kamino strategy directories retain receipt-to-account addresses only. Recognized receipts and already checked unmatched candidates reuse the session directory; a newly seen unmatched mint triggers another directory read. A failed lookup is retried, not cached as an empty success. They never cache quantities or rates. New mappings for an already checked unmatched mint require a later directory reload or restart.
- Other ownership discovery, missing dependency reads, final snapshot, prices and optional Kamino portfolio requests recur on every due refresh. New receipt/dependency shapes can change the count.

See [shared RPC scheduler](../../../src/scheduling/budget.rs), [transport](../../../src/chains/solana/rpc.rs) and [HTTP retries](../../../src/http.rs).
