# Arbitrum One network calls

[Network overview](README.md) · Current request flow, 2026-11-07.

## Endpoints

Public defaults are listed below. `chains.arbitrum.rpc_url`, its `rpc_url_env` override and token/protocol/price settings select the effective destinations.

| Service | HTTP method | URL | Calls |
| --- | --- | --- | --- |
| RPC | `POST` | `https://arb1.arbitrum.io/rpc` | Chain ID 42161, head, headers, Multicall reads and recurring wallet-topic logs. |
| Token identities | `GET` | `https://tokens.uniswap.org` | Session bootstrap; select chain 42161 and add bundled/configured identities. |
| Morpho | `POST` | `https://api.morpho.org/graphql` | Per-wallet `userByAddress(chainId:42161,address:wallet)` identities, up to four concurrently. |
| Uniswap v4 NFT inventory | `GET` | `{configured_uniswap_v4_indexer_url}/tokens/0xd88f38f930b7952f2db2432cb002e7abbf3dd869/instances?holder_address_hash={wallet}` | No default URL; no request unless configured. Conditional nonzero custody; continuation adds unique_token. |
| GMX oracle inputs | `GET` | `https://arbitrum-api-fallback.gmxinfra.io/prices/tickers` | One request per refresh with held GM/GLV shares. |
| DefiLlama prices | `GET` | `https://coins.llama.fi/prices/current/{comma-separated-ids}` | Up to two concurrent chunks of 50. Native ETH: coingecko:ethereum; ERC-20: arbitrum:{contract}. |

Complete [configured v4 NFT identity hints](README.md#configured-v4-identity-hints) skip inventory HTTP calls after canonical count/ownership proof. Incomplete hints retain the existing indexer or unknown-custody path.

All protocol contract reads use the same configured RPC URL. Protocol websites are not balance endpoints. Discovery APIs supply identities; RPC supplies quantities and conversions. USD reference prices are separate.

## RPC methods

| JSON-RPC method | Parameters / use | Timing |
| --- | --- | --- |
| `eth_chainId` | `[]`; require the chain ID above | Once after a successful session check. |
| `eth_blockNumber` | `[]`; choose block B | Initial and periodic head polling. |
| `eth_getBlockByNumber` | `["0x{B}", false]`; read hash/time | Before quantities and after prices. Later refreshes also validate the discovery checkpoint. |
| `eth_call` | Multicall3 `aggregate3` at `0xca11bde05977b3631167028862be2a173976ca11`, with `{"blockHash": B.hash, "requireCanonical": true}` | Protocol identities, ownership, quantities, rates, wallet balances and metadata. |
| `eth_getLogs` | Uniswap v4 manager address + outgoing/incoming `Transfer` wallet topics from the preceding checkpoint to B | Subsequent refreshes only when v4 is enabled; no startup history scan. |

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
          +-- GMX counts -> conditional directory pages -> shares
          |       -> held GLV composition || ticker API -> Reader NAV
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
| Adapter | [arbitrum/mod.rs](../../../src/chains/arbitrum/mod.rs) | Select chain settings and canonical deployments. |
| Session registry | [bootstrap.rs](../../../src/chains/evm/bootstrap.rs), [downloads.rs](../../../src/chains/evm/bootstrap/downloads.rs) | Engine adapters share one raw download per exact registry URL. Parsing/trust remain chain-local. Successes/failures are session-cached. Standalone constructors have separate sessions. |
| Catalogs | [evm/mod.rs](../../../src/chains/evm/mod.rs), [discovery.rs](../../../src/chains/evm/protocols/discovery.rs) | Enabled Curve/Pendle catalogs start with network/registry bootstrap and reuse the same cells during refresh. |
| Protocol read rounds | [batched.rs](../../../src/chains/evm/protocols/batched.rs), [readers.rs](../../../src/chains/evm/protocols/readers.rs), [claims.rs](../../../src/chains/evm/protocols/claims.rs) | Enabled independent readers share canonical rounds; API waits do not block ready RPC calls. Wallet identities join before dependent receipt claims. |
| Wallet hints | [wallet_discovery.rs](../../../src/chains/evm/protocols/wallet_discovery.rs), [wallet_indexes.rs](../../../src/chains/evm/protocols/wallet_indexes.rs) | Ethereum wallet APIs or chain-specific local candidates. |
| Morpho | [morpho.rs](../../../src/chains/evm/protocols/morpho.rs) | Up to four wallet HTTP requests concurrently, then owner/ID/factory/market checks. |
| Quantities/metadata | [collection](../../../src/chains/evm/refresh/collect.rs) | Protocol quantities precede wallet balances, avoiding receipt double counting; metadata follows known holdings/legs. |
| RPC/Multicall | [rpc.rs](../../../src/chains/evm/rpc.rs) | Serial chunks, pinned hash and in-batch context guards. |
| Prices | [prices.rs](../../../src/chains/evm/prices.rs) | At most two concurrent HTTP requests, 50 identities each. |
| Protocol reader | [gmx/mod.rs](../../../src/chains/evm/protocols/gmx/mod.rs) | Uses the same canonical block B. |
| Protocol reader | [compound.rs](../../../src/chains/evm/protocols/compound.rs) | Uses the same canonical block B. |
| Protocol reader | [aave.rs](../../../src/chains/evm/protocols/aave.rs) | Uses the same canonical block B. |
| Protocol reader | [vaults.rs](../../../src/chains/evm/protocols/vaults.rs) | Uses the same canonical block B. |
| Protocol reader | [uniswap.rs](../../../src/chains/evm/protocols/uniswap.rs) | Uses the same canonical block B. |

## Subsequent refreshes

1. Poll head; skip collection until cadence is due.
2. Read B's header; reuse registry/network bootstrap.
3. Validate the previous checkpoint and reconcile bounded Uniswap v4 NFT transfer logs to B, filtered to the position manager contract. With v4 disabled, no recurring log query is needed; ERC-20 and lending quantities are read directly. Changed hashes, large gaps or invalid catch-up reset discovery.
4. Reuse completed directories/identity hints; retry incomplete discovery. Morpho HTTP identities refresh each collection. GMX checks directory counts and reloads pages on changes/reset.
5. Reread quantities, ownership, conversions, metadata and prices; recheck B's hash and publish atomically.

## Batching, guards and retries

Every EVM chain uses the same [protocol read-round scheduler](../scheduling.md#scoped-read-batching). Independent readers submit their currently ready calls to one scope at B; replies resume their own next dependency. Combined inputs obey the configured chunk limit and execute serially, including the chain/block guards. Registry additions merge deterministically. GMX and v4 update only their owned session identity fields; dependent Curve/Convex claims merge their owned caches after a successful join. Final canonical revalidation still gates publication.

- Default Multicall chunk size: 150 business reads, configurable to 500. Each chunk adds chain-ID and block-height guards inside the same request.
- Arbitrum-family guards use `ArbSys.arbBlockNumber()` at `0x0000000000000000000000000000000000000064`, requiring local block B.
- Every quantity/metadata call uses B's hash and `requireCanonical:true`. Final hash, ownership, factory and ABI checks reject inconsistent snapshots and retain the preceding complete snapshot.
- Missing liability prices leave affected net positions unpriced; valued receipt shares are excluded from raw wallet totals.
- HTTP transport retries up to three attempts for retryable failures. Standard `eth_getLogs` retries HTTP 408 once after 250 ms. Rate limits retain bounded backoff; explicit log-range limits trigger the single-block fallback without repeating the rejected range. Structured HTTP 400 RPC range/result-limit errors also select that fallback; bare HTTP failures do not. [Shared log reconciliation](README.md#recurring-evm-log-reconciliation).
- GMX market and GLV directory pages share one Multicall stage after counts are known; pages hold at most 100 identities. [GMX call flow](gmx.md).

## Recent account activity

No activity reader is enabled for this chain; opening history adds no chain-specific activity requests.
