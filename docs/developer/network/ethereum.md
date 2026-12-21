# Ethereum network calls

[Network overview](README.md) · Current request flow, 2026-11-10.

## Endpoints

Public defaults are listed below. `chains.ethereum.rpc_url`, its `rpc_url_env` override and token/protocol/price settings select the effective destinations.

| Service | HTTP method | URL | Calls |
| --- | --- | --- | --- |
| RPC | `POST` | `https://ethereum-rpc.publicnode.com` | Chain ID 1, head, headers, Multicall reads and recurring wallet-topic logs. |
| Token identities | `GET` | `https://tokens.uniswap.org` | Session bootstrap; select chain 1 and add bundled/configured identities. |
| Morpho | `POST` | `https://api.morpho.org/graphql` | Per-wallet `userByAddress(chainId:1,address:wallet)` identities, up to four concurrently. |
| Curve directory | `GET` | `https://api.curve.finance/v1/getPools/all/ethereum` | Session catalog; starts in bootstrap. |
| Pendle directory | `GET` | `https://api-v2.pendle.finance/core/v2/markets/all?chainId=1&limit=100&skip={offset}` | Sequential catalog pages; starts in bootstrap and is session-cached. |
| Curve wallet | `GET` | `https://prices.curve.finance/v1/liquidity/ethereum/{wallet}/positions` | Initial/incomplete wallet pool identities. |
| Pendle wallet | `GET` | `https://api-v2.pendle.finance/core/v1/dashboard/positions/database/{wallet}?filterUsd=0` | Initial/incomplete wallet market/SY identities. |
| Convex directory | `GET` | `https://curve.convexfinance.com/api/curve/pools` | Optional pool identity hints. The canonical Booster reads proceed as soon as the pool count is available. |
| Routescan holdings | `GET` | `https://api.routescan.io/v2/network/mainnet/evm/1/etherscan/api?module=account&action=addresstokenbalance&address={wallet}&page={page}&offset={size}` | Initial or incomplete token and receipt identities. Sequential pages until a short page. Indexed quantities, decimals and prices are ignored. |
| Uniswap v4 NFT inventory | `GET` | `https://api.routescan.io/v2/network/mainnet/evm/1/address/{wallet}/erc721-holdings?limit=100` | Conditional nonzero custody. Filter by position manager and follow only opaque pagination cursors until the canonical count is met. |
| DefiLlama prices | `GET` | `https://coins.llama.fi/prices/current/{comma-separated-ids}` | Up to two concurrent chunks of 50. Native ETH: coingecko:ethereum; ERC-20: ethereum:{contract}. |

The former public Ethereum Blockscout URL can still appear in existing configs. If it denies access, the reader uses Routescan for the rest of the session. Custom indexer URLs keep their configured behavior.

Complete [configured v4 NFT identity hints](README.md#configured-v4-identity-hints) skip inventory HTTP calls after canonical count/ownership proof. Incomplete hints retain the existing indexer or unknown-custody path.

All protocol contract reads use the same configured RPC URL. Protocol websites are not balance endpoints. Discovery APIs supply identities; RPC supplies quantities and conversions. USD reference prices are separate.

`protocols.routescan_api_url` selects the Etherscan-compatible endpoint for token and receipt identities. Token inventory requests use pages of 500 on the default Routescan endpoint and 100 on configured alternatives. Each page must be a valid successful list or an explicit empty result. Duplicate, zero or invalid identities, oversized pages, missing lists and more than 50,000 identities reject the inventory. A partial sequence never certifies discovery as complete. Canonical on-chain reads determine current quantities. [Routescan rate limits](https://docs.routescan.io/plans-and-limits/rate-limits).

The default public RPC can reject older pinned state with HTTP 403 when archive access requires authentication. Long discovery or admission waits can age the selected block beyond the provider's recent-state allowance. These denials are permanent request failures, not overload feedback: the snapshot is retained and no mixed-block quantities are published. Access policy depends on the configured provider; the application does not assume a fixed recent-state window.

The canonical Morpho Blue singleton is `0xbbbbbbbbbb9cc5e90e3b3af64bdaf62c37eeffcb`, as published in [Morpho's deployment manifest](https://github.com/morpho-org/blue-points-subgraph/blob/main/subgraph.yaml). Market IDs resolve against this contract before current balances and accrued interest are used.


## RPC methods

| JSON-RPC method | Parameters / use | Timing |
| --- | --- | --- |
| `eth_chainId` | `[]`; require the chain ID above | Once after a successful session check. |
| `eth_blockNumber` | `[]`; choose block B | Initial and periodic head polling. |
| `eth_getBlockByNumber` | `["0x{B}", false]`; read hash/time | Before quantities and after prices. Later refreshes also validate the discovery checkpoint. |
| `eth_call` | Multicall3 `aggregate3` at `0xca11bde05977b3631167028862be2a173976ca11`, with `{"blockHash": B.hash, "requireCanonical": true}` | Protocol identities, ownership, quantities, rates, wallet balances and metadata. |
| `eth_getLogs` | Wallet-topic filters from the preceding checkpoint to B | Subsequent refreshes; no startup full-history RPC scan. |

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
          +-- Independent readers: Fluid, Compound III, Uniswap v2/v3/v4
          |       each follows its own discovery/quantity dependencies
          +-- Morpho wallet API -> factory/market/account reads (if enabled)
          +-- Curve/Pendle catalogs + wallet identity APIs
          +-- Convex Booster pool directory -> reward-pool stake balances
                  |
      Join independent reader identities, catalogs and wallet hints
                  |
      RPC receipt candidate balances
                  |
      Shared dependent rounds: Aave/Spark, vaults, Curve and Convex claims
                  |
      Expand vault/Curve legs -> Pendle claims if enabled -> expand again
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

Curve and Pendle use wallet hints to select relevant protocol contracts. Convex reads its canonical Booster pool count and pool identities before checking reward-pool principal. Mainnet reward-pool stakes do not appear as ERC-20 holdings. For multiple wallets, a single supply read per pool excludes pools with zero stake before checking wallet balances. Only open Curve and Convex positions trigger reward reads. Recurring wallet-topic RPC logs still discover new activity.

## Flow implementation map

Dependency execution and endpoint admission use [shared scheduling](../scheduling.md). The tasks below declare chain-specific work and state validation.

| Stage | Implementation | Dependencies |
| --- | --- | --- |
| Adapter | [ethereum/mod.rs](../../../src/chains/ethereum/mod.rs) | Select chain settings and canonical deployments. |
| Session registry | [bootstrap.rs](../../../src/chains/evm/bootstrap.rs), [downloads.rs](../../../src/chains/evm/bootstrap/downloads.rs) | Engine adapters share one raw download per exact registry URL. Parsing/trust remain chain-local. Successes/failures are session-cached. Standalone constructors have separate sessions. |
| Catalogs | [evm/mod.rs](../../../src/chains/evm/mod.rs), [discovery.rs](../../../src/chains/evm/protocols/discovery.rs) | Enabled Curve/Pendle catalogs start with network/registry bootstrap and reuse the same cells during refresh. |
| Protocol read rounds | [batched.rs](../../../src/chains/evm/protocols/batched.rs), [readers.rs](../../../src/chains/evm/protocols/readers.rs), [claims.rs](../../../src/chains/evm/protocols/claims.rs) | Enabled independent readers share canonical rounds; API waits do not block ready RPC calls. Wallet identities join before dependent receipt claims. |
| Wallet hints | [wallet_discovery.rs](../../../src/chains/evm/protocols/wallet_discovery.rs), [wallet_indexes.rs](../../../src/chains/evm/protocols/wallet_indexes.rs) | Ethereum wallet APIs or chain-specific local candidates. |
| Wallet token inventory | [wallet_inventory.rs](../../../src/chains/evm/protocols/wallet_inventory.rs) | Paginated Routescan identities feed the dependent ERC-20 receipt reads. |
| Morpho | [morpho.rs](../../../src/chains/evm/protocols/morpho.rs) | Up to four wallet HTTP requests concurrently, then owner/ID/factory/market checks. |
| Quantities/metadata | [collection](../../../src/chains/evm/refresh/collect.rs) | Protocol quantities precede wallet balances, avoiding receipt double counting; metadata follows known holdings/legs. |
| RPC/Multicall | [rpc.rs](../../../src/chains/evm/rpc.rs) | Serial chunks, pinned hash and in-batch context guards. |
| Prices | [prices.rs](../../../src/chains/evm/prices.rs) | At most two concurrent HTTP requests, 50 identities each. |
| Protocol reader | [aave.rs](../../../src/chains/evm/protocols/aave.rs) | Uses the same canonical block B. |
| Protocol reader | [fluid.rs](../../../src/chains/evm/protocols/fluid.rs) | Uses the same canonical block B. |
| Protocol reader | [compound.rs](../../../src/chains/evm/protocols/compound.rs) | Uses the same canonical block B. |
| Protocol reader | [vaults.rs](../../../src/chains/evm/protocols/vaults.rs) | Uses the same canonical block B. |
| Protocol reader | [curve.rs](../../../src/chains/evm/protocols/curve.rs) | Uses the same canonical block B. |
| Protocol reader | [pendle.rs](../../../src/chains/evm/protocols/pendle.rs) | Uses the same canonical block B. |
| Protocol reader | [uniswap.rs](../../../src/chains/evm/protocols/uniswap.rs) | Uses the same canonical block B. |

## RPC targets and dependencies inside readers

All rows below use `POST` to the configured RPC endpoint, with `eth_call` wrapping `Multicall3.aggregate3`. On-chain call names are contract reads, not separate HTTP requests.

| Reader | Targets / call order | Implementation and deployment constants |
| --- | --- | --- |
| Wallet | Native ETH through `getEthBalance`; accepted ERC-20 candidates through `balanceOf(wallet)`. Known protocol receipt tokens are excluded to avoid double counting. | [refresh](../../../src/chains/evm/refresh/mod.rs), [Multicall ABI](../../../src/chains/evm/abi.rs) |
| Aave / SparkLend | Data-provider identity, reserve/aToken directories, pool `getUserConfiguration` and risk summary → resolve occupied V3 reserve IDs → receipt mappings and `getUserReserveData` for relevant reserves. Indexed receipt candidates also find unpledged supplies. Debt discovery does not rely on token inventory. | [Aave reader and market deployments](../../../src/chains/evm/protocols/aave.rs) |
| Compound III | Comet `baseToken`, `numAssets`, `userBasic(wallet)` → only occupied collateral `getAssetInfo` → active base supply/debt and collateral balances. Empty accounts stop after the root reads. | [Compound reader and markets](../../../src/chains/evm/protocols/compound.rs) |
| Fluid | Lending resolver fToken directory; vault resolver/factory plus wallet NFT count and `positionsByUser` → ownership/identity validation → relevant vault/DEX state. Direct DEX supply/borrow checks still cover the DEX directory, batched together. No complete public wallet DEX API has been verified. | [Fluid reader](../../../src/chains/evm/protocols/fluid.rs), [resolver contracts](../../../src/chains/evm/protocols/fluid_abi.rs) |
| Morpho | GraphQL identities → canonical factory checks → Blue market/position/accrual reads. Vault balances/conversions go through the shared vault reader. Nested receipt candidates get additional factory checks. | [Morpho reader and contracts](../../../src/chains/evm/protocols/morpho.rs) |
| Shared vaults | Selected receipt shares and asset identity → conversions. Maple manager/withdrawal-manager identity → escrow/manual claims → impairment-aware values. Spark withdrawal intents and Maple queues are checked even when wallet shares are zero. | [Vaults and static deployments](../../../src/chains/evm/protocols/vaults.rs) |
| Uniswap v3 | Position manager factory/count → `tokenOfOwnerByIndex` → NFT ownership/position → canonical pool → slot, ticks and fee growth. | [Uniswap deployments and reader](../../../src/chains/evm/protocols/uniswap.rs) |
| Uniswap v2 | Explicit configured pairs only → factory/token/reserve/supply/accounting checks. No global pair scan. | [Uniswap reader](../../../src/chains/evm/protocols/uniswap.rs) |
| Uniswap v4 | Manager/pool-manager/count → indexed IDs if needed → NFT ownership/configuration → StateView pool/ticks/fee-growth state. | [V4 reader and contracts](../../../src/chains/evm/protocols/uniswap_v4.rs) |
| Curve | Wallet LP and gauge candidates → current balances → claimable rewards for positive gauge balances. Receipt expansion reads pool accounting for relevant LPs. | [Curve reader](../../../src/chains/evm/protocols/curve.rs) |
| Convex | Bootstrap uses Booster `poolLength` and `poolInfo`, then reward-pool stake balances. Indexed deposit receipts and wallet activity select further pools. Read claimable rewards and current extra reward identities for open pools. | [Convex reader](../../../src/chains/evm/protocols/convex.rs) |
| Pendle | Wallet-relevant market/PT/YT/SY identities, including closed markets → market/SY accounting, principal/yield and reward claims. | [Pendle reader](../../../src/chains/evm/protocols/pendle.rs) |
| Token metadata | ERC-20 `decimals`, plus `symbol` where needed; deduplicated across wallets and protocol legs. | [Metadata reader](../../../src/chains/evm/refresh/mod.rs) |


## Subsequent refreshes

1. Poll head; skip collection until cadence is due.
2. Read B's header; reuse registry/network bootstrap.
3. Validate the previous checkpoint and reconcile bounded wallet-topic logs to B. Changed hashes, large gaps or invalid catch-up reset discovery.
4. Reuse completed directories/identity hints; retry incomplete discovery. Morpho HTTP identities refresh each collection. GMX checks directory counts and reloads pages on changes/reset.
5. Reread quantities, ownership, conversions, metadata and prices; recheck B's hash and publish atomically.

## Batching, guards and retries

Every EVM chain uses the same [protocol read-round scheduler](../scheduling.md#scoped-read-batching). Independent readers submit their currently ready calls to one scope at B; replies resume their own next dependency. Combined inputs obey the configured chunk limit and execute serially, including the chain/block guards. Registry additions merge deterministically. GMX and v4 update only their owned session identity fields; dependent Curve/Convex claims merge their owned caches after a successful join. Final canonical revalidation still gates publication.

- Default Multicall chunk size: 150 business reads, configurable to 500. Each chunk adds chain-ID and block-height guards inside the same request.
- Block-height guards use `Multicall3.getBlockNumber()`; chain-ID guards use `getChainId()`.
- Every quantity/metadata call uses B's hash and `requireCanonical:true`. Final hash, ownership, factory and ABI checks reject inconsistent snapshots and retain the preceding complete snapshot.
- Missing liability prices leave affected net positions unpriced; valued receipt shares are excluded from raw wallet totals.
- HTTP transport retries up to three attempts for retryable failures. Standard `eth_getLogs` retries HTTP 408 once after 250 ms. Rate limits retain bounded backoff; explicit log-range limits trigger the single-block fallback without repeating the rejected range. Structured HTTP 400 RPC range/result-limit errors also select that fallback; bare HTTP failures do not. Ethereum retains its broader transfer/staking queries for receipt discovery. [Shared log reconciliation](README.md#recurring-evm-log-reconciliation).

## Recent account activity

| Trigger | HTTP endpoint | Flow |
| --- | --- | --- |
| Open history / refresh | `GET https://eth.blockscout.com/api/v2/addresses/{wallet}/transactions` | Follow next_page_params until latest N are complete; list includes details. |
| Enter if details unavailable | `GET https://eth.blockscout.com/api/v2/transactions/{hash}` | Selected transaction only. |

No startup requests. [Activity flow/configuration](evm-activity.md).
