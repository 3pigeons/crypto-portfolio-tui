# Monad network calls

[Network overview](README.md) · Current request flow, 2026-11-14.

## Endpoints

Public defaults are listed below. `chains.monad.rpc_url`, its `rpc_url_env` override and token/protocol/price settings select the effective destinations.

| Service | HTTP method | URL | Calls |
| --- | --- | --- | --- |
| RPC | `POST` | `https://rpc2.monad.xyz` | Chain ID 143, head, headers, Multicall reads, current native staking getters and recurring eth_queryLogs reconciliation. |
| Token identities | `GET` | `https://raw.githubusercontent.com/monad-crypto/token-list/main/tokenlist-mainnet.json` | Session bootstrap; select chain 143 and add bundled/configured identities. |
| Morpho | `POST` | `https://api.morpho.org/graphql` | Per-wallet `userByAddress(chainId:143,address:wallet)` identities, up to four concurrently. |
| Uniswap v4 NFT inventory | `GET` | `{configured_uniswap_v4_indexer_url}/tokens/0x5b7ec4a94ff9bedb700fb82ab09d5846972f4016/instances?holder_address_hash={wallet}` | No default URL; no request unless configured. Conditional nonzero custody; continuation adds unique_token. |
| DefiLlama prices | `GET` | `https://coins.llama.fi/prices/current/{comma-separated-ids}` | Up to two concurrent chunks of 50. Native MON: coingecko:monad; ERC-20: monad:{contract}. |

Complete [configured v4 NFT identity hints](README.md#configured-v4-identity-hints) skip inventory HTTP calls after canonical count/ownership proof. Incomplete hints retain the existing indexer or unknown-custody path.

All protocol contract reads use the same configured RPC URL. Protocol websites are not balance endpoints. Discovery APIs supply identities; RPC supplies quantities and conversions. USD reference prices are separate.

## RPC methods

| JSON-RPC method | Parameters / use | Timing |
| --- | --- | --- |
| `eth_chainId` | `[]`; require the chain ID above | Once after a successful session check. |
| `eth_blockNumber` | `[]`; choose block B | Initial and periodic head polling. |
| `eth_getBlockByNumber` | `["0x{B}", false]`; read hash/time | Before quantities and after prices. Later refreshes also validate the discovery checkpoint. |
| `eth_call` | Multicall3 `aggregate3` at `0xca11bde05977b3631167028862be2a173976ca11`, with `{"blockHash": B.hash, "requireCanonical": true}` | Protocol identities, ownership, quantities, rates, wallet balances and metadata. |
| `eth_queryLogs` | `[{"fromBlock": previous+1, "toBlock": B, "order":"asc", "filter":{"topics": topics}, "fields":{"logs":[...]}}]`; numbers are hex quantities | Preferred recurring reconciliation: owner-event and incoming-Transfer filters, each over the complete catch-up interval. Native staking uses direct getters and makes no log queries. |
| `eth_getLogs` | Wallet-topic filters, bounded ranges | Fallback when eth_queryLogs returns method-not-found (-32601) or method-not-supported (-32004); cached for the endpoint session. |

## First startup: actual order

Arrows are current await boundaries. Branches can overlap; joins wait for all incoming branches. Disabled/empty stages make no request.

```text
Worker starts
    +---- GET token registry --------------------------- [REG]
    +---- RPC eth_chainId -> eth_blockNumber -> select B
                  |
          RPC eth_getBlockByNumber(B)
                  |
          WAIT for header + [REG]
                  |
      Shared ReadBatch scope pinned to B
          +-- Independent readers: Neverland wrappers, Curvance, Aave/Neverland, Uniswap v3/v4
          |       each follows its own discovery/quantity dependencies
          +-- Morpho wallet API -> factory/market/account reads (if enabled)
          +-- Native MON: getDelegations pages -> getEpoch -> getDelegator
          |       (current delegations; explicit partial coverage)
          +-- local wallet/receipt hints
                  |
      Join independent reader identities, catalogs and wallet hints
                  |
      RPC receipt candidate balances
                  |
      Shared dependent rounds: vault shares and withdrawal claims
                  |
      Expand supported nested receipt legs
                  |
      End protocol read-round scope
                  |
      RPC native currency + accepted ERC-20 wallet balances
                  |
      RPC metadata -> reference price API
                  |
      RPC eth_getBlockByNumber(B), verify canonical hash
                  |
      Commit discovery checkpoint + publish chain snapshot
```

## Flow implementation map

Dependency execution and endpoint admission use [shared scheduling](../scheduling.md). The tasks below declare chain-specific work and state validation.

| Stage | Implementation | Dependencies |
| --- | --- | --- |
| Adapter | [monad/mod.rs](../../../src/chains/monad/mod.rs) | Select chain settings and canonical deployments. |
| Session registry | [bootstrap.rs](../../../src/chains/evm/bootstrap.rs), [downloads.rs](../../../src/chains/evm/bootstrap/downloads.rs) | Engine adapters share one raw download per exact registry URL. Parsing/trust remain chain-local. Successes/failures are session-cached. Standalone constructors have separate sessions. |
| Protocol read rounds | [batched.rs](../../../src/chains/evm/protocols/batched.rs), [readers.rs](../../../src/chains/evm/protocols/readers.rs), [claims.rs](../../../src/chains/evm/protocols/claims.rs) | Enabled independent readers share canonical rounds; API waits do not block ready RPC calls. Wallet identities join before dependent receipt claims. |
| Wallet hints | [wallet_discovery.rs](../../../src/chains/evm/protocols/wallet_discovery.rs), [wallet_indexes.rs](../../../src/chains/evm/protocols/wallet_indexes.rs) | Monad uses curated/local candidates; Ethereum wallet-index APIs are not called. |
| Morpho | [morpho.rs](../../../src/chains/evm/protocols/morpho.rs) | Up to four wallet HTTP requests concurrently, then owner/ID/factory/market checks. |
| Event reconciliation | [reconciliation.rs](../../../src/chains/evm/reconciliation.rs), [query_logs.rs](../../../src/chains/evm/reconciliation/query_logs.rs) | Prefer Monad query pages; standard fallback is an endpoint capability decision. Validate complete ranges before consuming events. |
| Quantities/metadata | [collection](../../../src/chains/evm/refresh/collect.rs) | Protocol quantities precede wallet balances, avoiding receipt double counting; metadata follows known holdings/legs. |
| RPC/Multicall | [rpc.rs](../../../src/chains/evm/rpc.rs) | Serial chunks, pinned hash and in-batch context guards. |
| Prices | [prices.rs](../../../src/chains/evm/prices.rs) | At most two concurrent HTTP requests, 50 identities each. |
| Protocol reader | [neverland.rs](../../../src/chains/evm/protocols/neverland.rs) | Uses the same canonical block B. |
| Protocol reader | [curvance.rs](../../../src/chains/evm/protocols/curvance.rs) | Uses the same canonical block B. |
| Native staking | [staking.rs](../../../src/chains/monad/staking.rs), [staking/discovery.rs](../../../src/chains/monad/staking/discovery.rs), [ABI](../../../src/chains/monad/staking/abi.rs) | Wallet-scoped current delegation pages and quantities at canonical B; explicit withdrawal/exited-validator coverage limits; fixture coverage in [tests/monad_staking.rs](../../../tests/monad_staking.rs). |
| Protocol reader | [aave.rs](../../../src/chains/evm/protocols/aave.rs) | Uses the same canonical block B. |
| Protocol reader | [vaults.rs](../../../src/chains/evm/protocols/vaults.rs) | Uses the same canonical block B. |
| Protocol reader | [uniswap.rs](../../../src/chains/evm/protocols/uniswap.rs) | Uses the same canonical block B. |

## Subsequent refreshes

1. Poll head; skip collection until cadence is due.
2. Read B's header; reuse registry/network bootstrap.
3. Validate the previous checkpoint and reconcile wallet-topic logs through `eth_queryLogs`, or its standard fallback. Changed checkpoint hashes, backwards cursors and gaps over 10,000 blocks reset discovery.
4. Reuse completed directories/identity hints; retry incomplete discovery. Morpho HTTP identities refresh each collection.
5. Reread quantities, ownership, conversions, metadata and prices; recheck B's hash and publish atomically.

## Native MON staking

`chains.monad.protocols.staking` defaults to true. The reader uses the canonical native staking precompile at `0x0000000000000000000000000000000000001000` through Multicall3 `aggregate3`. Getters require `CALL`, not `STATICCALL`; there is no deployment bytecode check for this precompile. Every Multicall retains chain/block guards and the same EIP-1898 block hash as wallet balances. No signed transactions, state overrides or write selectors are used.

The reader enumerates only current `getDelegations(wallet,startValId)` pages at B. It starts at cursor 0, follows the returned linked-list cursor (not numeric ID ordering), requires completion within 32 pages and rejects repeated IDs/cursors. Each page has at most 100 IDs, and `max_positions_per_wallet` bounds the total. Enumeration is fresh for every refresh; removed validators do not leave stale cached positions. Its work depends on the wallet's current delegation count, not the chain's age. There is no genesis scan, historical event cache, withdrawal-slot sweep or staking `eth_queryLogs` call.

`getEpoch()` supplies the epoch and delay flag when current delegations exist. `getDelegator(validator,wallet)` updates epoch transitions and reward accrual inside the read simulation, returning disjoint active stake, `deltaStake`, `nextDeltaStake` and current unclaimed rewards. Their exact wei amounts become separate native MON components. Reward accumulators, validator-wide stake, historical payouts and wallet balances are not added again. Native MON pricing uses `coingecko:monad`; missing/stale prices leave the staking position unpriced.

The current-delegation list does not enumerate pending withdrawals or rewards for fully exited validators. These claims are outside this reader's coverage. A `Native MON staking coverage incomplete` notice remains visible and marks the portfolio and saved observations partial, including when no current delegations are returned. No zero-valued withdrawal/reward positions or complete staking totals are invented. The valid current-state batch can publish, sample a visibly partial chart bar and satisfy a queued partial capture without waiting for historical backfill. The one-shot CLI follows the same behavior.

`tokens.ignore` with the native currency identity skips these MON asset reads and their coverage notice consistently with explicitly ignored wallet MON. `staking = false` excludes the reader entirely. Malformed responses, invalid pagination or canonical revalidation failures still reject the complete chain batch and retain prior values and freshness. Liquid staking ERC-20 holdings and their external custody/withdrawal mechanisms are separate from this reader.

Primary references: [staking API and ABI](https://docs.monad.xyz/reference/staking/api), [staking overview](https://docs.monad.xyz/reference/staking/overview), [node getter, undelegation and withdrawal behavior](https://github.com/monad-crypto/monad/blob/main/category/execution/monad/staking/staking_contract.cpp).

## Recurring log reconciliation

All requests use the same Monad portfolio RPC URL and its shared endpoint queue. A separate `[chains.monad.activity]` endpoint is for the recent-transaction feed only; it does not change the portfolio log endpoint.

```text
Previous committed checkpoint + selected block B
    |
    v
RPC: verify previous checkpoint header/hash
    |
    +---- backwards block / changed hash / gap > 10,000
    |         -> reset discovery -> continue bootstrap/protocol reads
    |
    v
eth_queryLogs supported for this session?
    |
    +---- yes: owner-event filter over previous+1 .. B
    |           -> follow ascending cursor pages until B
    |           -> incoming-Transfer filter over the same interval
    |           -> follow ascending cursor pages until B
    |                |
    |                +---- -32601 / -32004
    |                |       -> remember unsupported
    |                |       -> discard partial query results
    |                |       -> restart interval with standard fallback
    |                |
    |                +---- invalid/incomplete/other failed query
    |                        -> reject refresh; retain previous snapshot
    |
    +---- no / unsupported:
    |       eth_getLogs: two topic filters per <=2,000-block range
    |       rejected multi-block ranges -> session single-block mode
    |       single-block catch-up >64 blocks -> reset discovery
    |
    v
Merge recognized token/NFT/protocol events into discovery hints
    |
Continue fresh protocol and wallet reads pinned to B
    |
Final B hash check -> commit discovery checkpoint + publish
```

Query requests select `address`, `blockNumber`, `blockHash`, `transactionHash`, `transactionIndex`, `logIndex`, `topics`, `data` and `removed`. They omit `target`; the server's response budget determines page boundaries. A short or empty page does not finish a scan unless `cursorBlock.number == B`.

Each filter is limited to 32 pages, 100,000 logs and 30 seconds overall. Every page validates the requested start/end, cursor bounds, end hash against B, and start parent against the previous checkpoint/page cursor. Returned block hashes must agree across references and logs. Rows must be in strict block/log-index order, unique, inside the page, not removed and match the topic filter. Both filters must complete before their events enter the protocol reader.

Unsupported-method responses disable query probing across adapter clones for the session. Invalid parameters, unavailable ranges, oversized-block (-32005), HTTP failures, invalid cursors and hash/filter mismatches do not select the standard fallback. They fail the current refresh. Discovery quantities and checkpoints commit only after the final snapshot succeeds.

Source: [reconciliation.rs](../../../src/chains/evm/reconciliation.rs), [reconciliation/query_logs.rs](../../../src/chains/evm/reconciliation/query_logs.rs), [rpc.rs](../../../src/chains/evm/rpc.rs).

## Batching, guards and retries

Every EVM chain uses the same [protocol read-round scheduler](../scheduling.md#scoped-read-batching). Independent readers submit their currently ready calls to one scope at B; replies resume their own next dependency. Combined inputs obey the configured chunk limit and execute serially, including the chain/block guards. Registry additions merge deterministically. GMX and v4 update only their owned session identity fields; dependent Curve/Convex claims merge their owned caches after a successful join. Final canonical revalidation still gates publication.

- Default Multicall chunk size: 150 business reads, configurable to 500. Each chunk adds chain-ID and block-height guards inside the same request.
- Block-height guards use `Multicall3.getBlockNumber()`; chain-ID guards use `getChainId()`.
- Every quantity/metadata call uses B's hash and `requireCanonical:true`. Final hash, ownership, factory and ABI checks reject inconsistent snapshots and retain the preceding complete snapshot.
- Missing liability prices leave affected net positions unpriced; valued receipt shares are excluded from raw wallet totals.
- HTTP transport retries up to three attempts for retryable failures. RPC JSON 429 and non-query rate-limit responses retain bounded backoff. Query -32005 is a page/block budget failure. The standard `eth_getLogs` fallback retries HTTP 408 once after 250 ms; transient HTTP/transport failures do not select single-block mode. Explicit standard-log range limits are narrowed without repeating the rejected range. [Shared log reconciliation](README.md#recurring-evm-log-reconciliation).
- Monad portfolio/default activity share one endpoint queue; a separate activity RPC has its own queue/network check.

## Recent wallet activity

The effective activity RPC defaults to `https://rpc2.monad.xyz`. These reads are on demand; no startup activity calls.

```text
Open history / refresh activity
  -> shared eth_chainId check (or separate endpoint check)
  -> eth_queryTransactions: sender and recipient filters
     first query uses fromBlock="finalized"; reuse returned block/hash
     sequential bounded pages under the endpoint queue
  -> validate anchors/cursors -> merge latest N
Enter -> use included details; no extra request
```

`eth_queryTransactions` returns hashes, blocks/indexes, addresses, calldata/value, execution/gas status and block times. Configuration: `[chains.monad.activity]` (`rpc_url`, `rpc_url_env`, `max_pages`, `timeout_seconds`); defaults eight pages and a 30-second overall budget. [Implementation](../../../src/chains/monad/activity.rs).
