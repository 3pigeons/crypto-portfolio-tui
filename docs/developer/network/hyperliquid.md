# Hyperliquid Core network calls

[Network overview](README.md) · Current request flow, 2026-11-16.

## Endpoints

| Service | HTTP method | URL | Calls |
| --- | --- | --- | --- |
| Cadence RPC | `POST` | `https://rpc.hyperliquid.xyz/evm` | Verify mainnet chain ID 999; read the Core block-number precompile. |
| Info API | `POST` | `https://api.hyperliquid.xyz/info` | Venue identities, account state, spot marks and optional borrow/lend state. |
| Explorer API | `POST` | `https://rpc.hyperliquid.xyz/explorer` | On-demand recent activity only; no portfolio startup calls. |

`chains.hyperliquid.rpc_url`, `rpc_url_env`, `api_url` and `explorer_url` select the effective endpoints. No API key is configured. This adapter tracks HyperCore; its EVM RPC is used only for network verification and Core cadence.

## RPC and Info request bodies

| Destination | Method / JSON body | Timing |
| --- | --- | --- |
| Cadence RPC | `eth_chainId`, params `[]` | Once after a successful session check; require 999. |
| Cadence RPC | `eth_call`, params `[{"to":"0x0000000000000000000000000000000000000809","data":"0x"},"latest"]` | Initial and periodic Core head polling; not an EVM block-number poll. |
| Info | `{"type":"perpDexs"}` | Once per successful session bootstrap when perps are enabled. |
| Info | `{"type":"allPerpMetas"}` | Runs alongside perpDexs; validate venue order/names and collateral identities. |
| Info | `{"type":"spotMetaAndAssetCtxs"}` | One shared token/market/mark response in the financial read group. |
| Info | `{"type":"userAbstraction","user":wallet}` | Identity stage per wallet; determine account mode before declaring financial reads, then verify it again after financial reads finish. |
| Info | `{"type":"userRole","user":wallet}` | Identity stage per wallet; validate user/subaccount/vault role, reject agents. |
| Info | `{"type":"spotClearinghouseState","user":wallet}` | Per wallet each refresh; spot totals and holds. |
| Info | `{"type":"userVaultEquities","user":wallet}` | Per wallet if vault tracking is enabled. |
| Info | `{"type":"delegatorSummary","user":wallet}` | Per wallet if staking is enabled. |
| Info | `{"type":"clearinghouseState","user":wallet,"dex":venue}` | Per selected venue per wallet; waits for venue bootstrap, including empty accounts. |
| Info | `{"type":"borrowLendUserState","user":wallet}` | Portfolio-margin wallets only; included in the financial read group after identity resolution. |

## First startup: actual order

```text
HyperCore worker starts
    |
    +---- RPC eth_chainId -> Core block-number precompile
    |
    +---- Info perpDexs + allPerpMetas -> validated venue identities ----+
    |                                                                 |
    +---- Per-wallet userAbstraction + userRole -----------------------+
                                                                      |
                                           Declare financial read group
                                                                      |
                                    Wait for shared provider admission
                                    (no financial response acquired yet)
                                                                      |
                                  Fill available slots within adapter cap
                                      |                 |               |
                                 spot marks       wallet roots     venue states
                                                    + conditional borrow/lend
                                      |                 |               |
                                      +-----------------+---------------+
                                                        |
                                      Validate modes, roles and freshness
                                                        |
                                       Publish one complete Core update
```

Venue metadata overlaps wallet mode/role identities. Once these identities finish, the adapter declares one financial read group containing shared spot marks, wallet roots, per-venue positions, conditional borrow/lend reads. Every member passes shared adaptive admission, up to the configured HyperCore concurrency (four by default). A bounded burst can overlap ready reads; subsequent requests wait for the learned sending interval. No JSON-array Info request or API-specific weight table is used. Initial provider admission precedes the first financial response; later admission waits are part of the accepted financial response span. Failed requests retry through the shared transport while successful replies retain their actual receipt times. After financial reads finish, fresh account-mode replies must agree with the modes used to select the reads. Provider timestamps are validated at receipt.

## Flow implementation map

Dependency execution and endpoint admission use [shared scheduling](../scheduling.md). The tasks below declare chain-specific work and state validation.

| Stage | Implementation | Dependencies |
| --- | --- | --- |
| Network/head | [mod.rs](../../../src/chains/hyperliquid/mod.rs) | Reuse the successful mainnet check; head is the Core block-number precompile. |
| Venue bootstrap | [bootstrap.rs](../../../src/chains/hyperliquid/bootstrap.rs) | perpDexs and allPerpMetas overlap; cache identities only. Selected perp_dexes are validated against the directory. |
| Refresh/wallet branches | `refresh_snapshot` / `financial_reads` in [refresh.rs](../../../src/chains/hyperliquid/refresh.rs) | Identity branches finish before one financial read group; shared spot marks, account roots, venue states and conditional borrow/lend reads join before valuation. |
| Spot marks | [markets.rs](../../../src/chains/hyperliquid/markets.rs) | One fresh directory/mark response shared across wallets; no per-token external price API. |
| Request budgets | `info`, `rpc` in [mod.rs](../../../src/chains/hyperliquid/mod.rs) | Shared configured concurrency ceiling and the common transport timeout/retry policy. |

## Subsequent refreshes and state checks

- Poll the Core block-number precompile; collect when the configured block cadence is due or refresh is requested. The worker awaits its current refresh before polling again.
- Reuse successful network/venue bootstrap. Reread all enabled account states and spot metadata/marks. Failed venue bootstrap can retry; new venue identities require a restart after successful bootstrap.
- Info responses are latest API state, not block-pinned. Shared collection timing leaves initial collection unbounded and learns later work allowances from accepted durations. There is no separate financial acquisition timer. Each perp timestamp is checked against its own response receipt time using `max_state_age_seconds`; queueing later work does not age an earlier reply for that check. Sources retain the first financial response’s receipt time and describe the full receipt-to-completion interval.
- Classic accounts add venue margin equity once. Unified/portfolio-margin trading equity uses spot; perp overview rows are not added a second time. Nonzero unreconciled native borrow/lend claims remain explicitly unpriced.
- Spot totals include holds; vault rows use wallet equity; staking includes delegated, undelegated and pending withdrawals once. No historical rewards or per-vault AUM scans.
- Any mandatory request, mode/role or freshness failure retains the previous complete chain snapshot.

## Recent Core activity

```text
Open history / refresh activity
  -> reuse mainnet check
  +-> POST Explorer {"type":"userDetails","user":wallet} ---------+
  +-> POST Info {"type":"userNonFundingLedgerUpdates","user":wallet}+
                                                               |
                                  merge hashes/events -> latest N
Enter -> use included details; no extra request
```

These are on-demand wallet requests using the same semaphore. They add no startup or periodic portfolio calls. Ledger-only events retain their timestamps without inventing execution blocks. [Implementation](../../../src/chains/hyperliquid/activity.rs).
