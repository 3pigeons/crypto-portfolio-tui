# Base network calls

[Network overview](README.md) · Current request flow, 2026-11-08.

## Endpoints

Public defaults are listed below. `chains.base.rpc_url`, its `rpc_url_env` override and token/protocol/price settings select the effective destinations.

| Service | HTTP method | URL | Calls |
| --- | --- | --- | --- |
| RPC | `POST` | `https://base.drpc.org` | Chain ID 8453, head, headers, Multicall reads and recurring wallet-topic logs. |
| Token identities | `GET` | `https://tokens.uniswap.org` | Session bootstrap; select chain 8453 and add bundled/configured identities. |
| Morpho | `POST` | `https://api.morpho.org/graphql` | Per-wallet `userByAddress(chainId:8453,address:wallet)` identities, up to four concurrently. |
| Uniswap v4 NFT inventory | `GET` | `{configured_uniswap_v4_indexer_url}/tokens/0x7c5f5a4bbd8fd63184577525326123b519429bdc/instances?holder_address_hash={wallet}` | No default URL; no request unless configured. Conditional nonzero custody; continuation adds unique_token. |
| DefiLlama prices | `GET` | `https://coins.llama.fi/prices/current/{comma-separated-ids}` | Up to two concurrent chunks of 50. Native ETH: coingecko:ethereum; ERC-20: base:{contract}. |

Complete [configured v4 NFT identity hints](README.md#configured-v4-identity-hints) skip inventory HTTP calls after canonical count/ownership proof. Incomplete hints retain the existing indexer or unknown-custody path.

All protocol contract reads use the same configured RPC URL. Protocol websites are not balance endpoints. Discovery APIs supply identities; RPC supplies quantities and conversions. USD reference prices are separate.

## RPC methods

Base's canonical Morpho Blue singleton is `0xbbbbbbbbbb9cc5e90e3b3af64bdaf62c37eeffcb`; see [Morpho's chain-specific singleton notes](https://github.com/morpho-org/morpho-bots/blob/main/bots/blue-liquidation/README.md). Indexed market IDs are validated against this deployment.

Vault V1 membership checks accept either the current factory `0xff62a7c278c62ed665133147129245053bbf5918` or the legacy factory `0xa9c3d3a366466fa809d1ae982fb2c46e5fc41101`. The legacy deployment has the same runtime bytecode and canonical Blue immutable as its Ethereum counterpart. Each candidate still needs a positive `isMetaMorpho` result at the chosen canonical block. Vault V2 retains its separate factory check.

| JSON-RPC method | Parameters / use | Timing |
| --- | --- | --- |
| `eth_chainId` | `[]`; require the chain ID above | Once after a successful session check. |
| `eth_blockNumber` | `[]`; choose block B | Initial and periodic head polling. |
| `eth_getBlockByNumber` | `["0x{B}", false]`; read hash/time | Before quantities and after prices. Later refreshes also validate the discovery checkpoint. |
| `eth_call` | Multicall3 `aggregate3` at `0xca11bde05977b3631167028862be2a173976ca11`, with `{"blockHash": B.hash, "requireCanonical": true}` | Protocol identities, ownership, quantities, rates, wallet balances and metadata. |
| `eth_getLogs` | Uniswap v4 manager address + outgoing/incoming `Transfer` wallet topics from the preceding checkpoint to B, in chunks of at most 100 blocks | Subsequent refreshes only when v4 is enabled; no startup history scan. |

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
          +-- Independent readers: Compound III, Aave, Uniswap v3/v4
          |       each follows its own discovery/quantity dependencies
          +-- Morpho wallet API -> factory/market/account reads (if enabled)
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
      RPC metadata || reference price API
                  |
      RPC eth_getBlockByNumber(B), verify canonical hash
                  |
      Commit discovery checkpoint + publish chain snapshot
```

Within the shared RPC rounds, all currently ready reader requests are concatenated into one Multicall input. The first round contains the enabled Compound, v3, v4 and Aave root checks. Reply slices return to the originating readers in order. Readers then submit their dependent calls; ready requests from different protocols share later rounds too. An outstanding API does not hold ready RPC work. API-derived Morpho and v4 requests join subsequent rounds once their identities arrive. Configured chunk limits can split any round into multiple serial RPC requests.

Each reader uses a private copy of the token registry. Registry additions and verification upgrades merge at the protocol join. V4 discovery updates are kept local to the refresh until the final canonical-header check succeeds. There is no cross-refresh quantity cache or timer-based batching window.

## Flow implementation map

Dependency execution and endpoint admission use [shared scheduling](../scheduling.md). The tasks below declare chain-specific work and state validation.

| Stage | Implementation | Dependencies |
| --- | --- | --- |
| Adapter | [base/mod.rs](../../../src/chains/base/mod.rs) | Select chain settings and canonical deployments. |
| Session registry | [bootstrap.rs](../../../src/chains/evm/bootstrap.rs), [downloads.rs](../../../src/chains/evm/bootstrap/downloads.rs) | Engine adapters share one raw download per exact registry URL. Parsing/trust remain chain-local. Successes/failures are session-cached. Standalone constructors have separate sessions. |
| Protocol branches | [batched.rs](../../../src/chains/evm/protocols/batched.rs) | Shared EVM orchestration starts Compound, v3, v4, Aave and Morpho readers; merges identities before dependent vault claims and shared receipt expansion. |
| Ready-read batching | [scheduling/batch.rs](../../../src/scheduling/batch.rs), [rpc.rs](../../../src/chains/evm/rpc.rs) | Scoped request/reply routing; transport retains canonical pinning, configured chunking and serial execution. |
| Morpho | [morpho.rs](../../../src/chains/evm/protocols/morpho.rs) | Up to four wallet HTTP requests concurrently with the protocol RPC rounds, then owner/ID/factory/market checks in shared rounds. |
| Quantities/metadata | [collection](../../../src/chains/evm/refresh/collect.rs) | Protocol quantities precede wallet balances, avoiding receipt double counting. Metadata and prices overlap after held identities are known. |
| RPC/Multicall | [rpc.rs](../../../src/chains/evm/rpc.rs) | Serial chunks, pinned hash and in-batch context guards. |
| Prices | [prices.rs](../../../src/chains/evm/prices.rs) | At most two concurrent HTTP requests, 50 identities each. |
| Protocol reader | [aave.rs](../../../src/chains/evm/protocols/aave.rs) | Uses the same canonical block B. |
| Protocol reader | [compound.rs](../../../src/chains/evm/protocols/compound.rs) | Uses the same canonical block B. |
| Protocol reader | [vaults.rs](../../../src/chains/evm/protocols/vaults.rs) | Uses the same canonical block B. |
| Protocol reader | [uniswap.rs](../../../src/chains/evm/protocols/uniswap.rs) | Uses the same canonical block B. |

## Subsequent refreshes

1. Poll head; skip collection until cadence is due.
2. Read B's header; reuse registry/network bootstrap.
3. Validate the previous checkpoint and reconcile bounded Uniswap v4 NFT transfer logs to B, filtered to the position manager contract. With v4 disabled, no recurring log query is needed; ERC-20 and lending quantities are read directly. Changed hashes, large gaps or invalid catch-up reset discovery.
4. Reuse v4 NFT identities when counts and reconciled transfers permit; retry incomplete discovery. Morpho HTTP identities refresh each collection.
5. Reread quantities, ownership, conversions, metadata and prices; recheck B's hash and publish atomically.

## Batching, guards and retries

Every EVM chain uses the same [protocol read-round scheduler](../scheduling.md#scoped-read-batching). Independent readers submit their currently ready calls to one scope at B; replies resume their own next dependency. Combined inputs obey the configured chunk limit and execute serially, including the chain/block guards. Registry additions merge deterministically. GMX and v4 update only their owned session identity fields; dependent Curve/Convex claims merge their owned caches after a successful join. Final canonical revalidation still gates publication.

- The same shared protocol rounds run at startup and on subsequent refreshes. Disabled readers and empty batches send no requests.
- Default Multicall chunk size: 150 business reads, configurable to 500. Each chunk adds chain-ID and block-height guards inside the same request.
- Block-height guards use `Multicall3.getBlockNumber()`; chain-ID guards use `getChainId()`.
- Every quantity/metadata call uses B's hash and `requireCanonical:true`. Final hash, ownership, factory and ABI checks reject inconsistent snapshots and retain the preceding complete snapshot.
- Missing liability prices leave affected net positions unpriced; valued receipt shares are excluded from raw wallet totals.
- HTTP transport retries up to three attempts for retryable failures. Standard `eth_getLogs` retries HTTP 408 once after 250 ms. Rate limits retain bounded backoff; explicit log-range limits trigger the single-block fallback without repeating the rejected range. Structured HTTP 400 JSON-RPC range/result-limit errors are classified before selecting that fallback; dRPC codes 35/38 require range/result-limit wording. Other HTTP failures do not select it. HTTP 400 bodies are bounded to 64 KiB and require a matching JSON-RPC error envelope; their text is never displayed. [Shared log reconciliation](README.md#recurring-evm-log-reconciliation).

## Recent account activity

No activity reader is enabled for this chain; opening history adds no chain-specific activity requests.
