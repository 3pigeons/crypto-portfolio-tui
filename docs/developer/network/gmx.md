# GMX v2 pool calls: Arbitrum and Avalanche

[Network overview](README.md) · Current request flow, 2026-11-07.

## Coverage

GMX is enabled by default under `[chains.arbitrum.protocols]` and `[chains.avalanche.protocols]`. Set `gmx = false` to skip every GMX read. The shared reader is in [protocols/gmx](../../../src/chains/evm/protocols/gmx/mod.rs), with separate ABI, directory-refresh and price-input modules.

Supported: directly wallet-held **GM market shares** and **GLV vault shares**, including swap-only GM pools and GLV exposure to multiple markets. Share balances, current pool identities, GLV composition, on-chain share decimals and Reader NAV all use the chain snapshot's canonical block **B**. Every source publishes together after the existing final hash recheck.

V1/GLP, perpetual trading positions, GMX/esGMX staking, external farm or vault custody, incentive/airdrop claims, and pending deposit/withdrawal/shift requests are excluded. GMX v2 pool NAV includes accrued pool fees and capped trader PnL; these are not added as separate reward claims. Direct shares alone do not imply coverage of pending or externally deposited shares.

## Deployments and destinations

Addresses were checked against the official GMX deployment documentation and SDK configuration.

| Contract | Arbitrum One (42161) | Avalanche C-Chain (43114) |
| --- | --- | --- |
| DataStore | `0xfd70de6b91282d8017aa4e741e9ae325cab992d8` | `0x2f0b22339414aded7d5f06f9d604c7ff5b2fe3f6` |
| Reader | `0xfa26cbb46e2614609406de08ca1dc7f70a684184` | `0xa34320a507493c71fe35e982e496f7c5d1a7fa02` |
| GlvReader | `0x85fcbd684d08053f1efab302dcb04f22e20e65b1` | `0x321eb66dd95ad33715ee615aab8dac6394e7b3f9` |

The RPC is the chain's configured endpoint; no additional RPC provider is introduced. Calls below go through the shared `Multicall3.aggregate3` path, with EIP-1898 `blockHash`, `requireCanonical:true`, and per-chunk chain/block guards. Arbitrum uses ArbSys's L2 block number. Avalanche uses the ordinary EVM block guard.

| HTTP destination | Request | Lifetime and dependency |
| --- | --- | --- |
| Configured chain RPC | `eth_call` / Multicall containing `DataStore.getAddressCount(MARKET_LIST)` and `getAddressCount(GLV_LIST)` | One batch each due refresh; these are two contract reads, not two HTTP requests. |
| Same RPC | Reader `getMarkets(dataStore,start,end)` / GlvReader `getGlvs(dataStore,start,end)` | First refresh, then on count changes/reset. All known market/GLV page calls share one Multicall stage. Pages contain at most 100 identities; maximum 1,000 per directory. |
| Same RPC | ERC-20 `balanceOf(wallet)` for canonical GM and GLV contracts | Every due refresh, batched across all wallets. No historical ownership scan and no wallet-balance HTTP API. |
| Same RPC | GlvReader `getGlvInfo(dataStore,glv)` | Only held GLVs, once per unique vault; rereads current underlying market IDs at B. |
| Same RPC | Reader `getMarket(dataStore,market)` | Deduplicated held GM pools plus markets backing held GLVs. Verify each identity and each GLV's common long/short pair. |
| Same RPC | Reader `getMarketTokenPrice(...)` or GlvReader `getGlvTokenPrice(...)` | Only held pool/vault identities with complete acceptable oracle inputs; one NAV read per unique receipt, shared across wallets. |
| `https://arbitrum-api-fallback.gmxinfra.io/prices/tickers` | GET | Arbitrum oracle inputs once per due refresh with nonzero GM/GLV holdings. |
| `https://avalanche-api-fallback.gmxinfra.io/prices/tickers` | GET | Avalanche oracle inputs under the same conditions. |
| Configured chain RPC | ERC-20 `decimals()` for held receipts | Existing shared metadata stage at B. Reader-derived quotes require 18 decimals. |

`gmx_oracle_url` overrides the chain's Oracle API base URL. The configured base receives `/prices/tickers`. The documented fallback hosts worked during implementation; the primary `*-api.gmxinfra.io` hosts returned HTTP 403 in this environment. There is no automatic primary-host probe or retry across different providers. Ordinary transport retries follow the shared HTTP client.

There are no calls to V1 contracts, token-holder indexers, GMX GraphQL, market-balance REST endpoints, Chainlink aggregators or GMX transaction/relay APIs. The existing Uniswap token bootstrap and generic DefiLlama pricing remain separate. GM/GLV identities come from the canonical DataStore/Readers, including markets an HTTP listing might omit.

## Dependency order and request counts

GMX runs as an independent branch inside the shared protocol read-round scope. Its ready catalog, share and NAV calls can share Multicall rounds with other enabled readers; oracle HTTP work does not hold ready RPC work. Multicall chunks remain sequential on the configured endpoint.

```text
Select canonical block B through the existing chain refresh
→ Multicall: GM/GLV directory counts
→ if first refresh or counts changed: market + GLV pages batched together at B
→ Multicall chunk(s): all configured wallets' GM and GLV share balances
→ if there are held shares:
   ├─ GET GMX /prices/tickers
   └─ Multicall: current composition of unique held GLVs
   → Multicall: unique held/backing GM market identities
   → Multicall: GM/GLV lower-bound NAV using accepted oracle inputs
→ continue the other protocol and wallet stages
→ shared metadata at B, excluding GM/GLV shares from raw wallet totals
→ generic DefiLlama quotes for other assets
→ final canonical hash recheck → publish the entire chain snapshot
```

Let **M** be the GM directory size, **G** the GLV directory size, **W** configured wallets, **H** unique held GLVs, **P** unique held/backing GM markets, and **V** unique held receipts with usable oracle inputs. With Multicall batch size **C**, the GMX-specific chunk counts when executed alone are:

- Directory counts: **ceil(2/C)**; one request at the default chunk size.
- First refresh / changed directory: **ceil((ceil(M/100) + ceil(G/100)) / C)** Multicall RPC requests for the known page calls; **0** when reused.
- Share quantities: **ceil(W × (M + G) / C)**.
- Held GLV composition: **ceil(H/C)**.
- Held/backing market identities: **ceil(P/C)**.
- NAV: **ceil(V/C)**.

A zero-sized stage makes no RPC request. Add one independent HTTP ticker request if shares are held. Each nonempty Multicall chunk also carries two context reads. Ready GMX calls can share Multicall chunks with other enabled protocol readers, so these isolated chunk counts are not additive to an observed whole-chain HTTP count. Chain header checks, metadata, wallet calls and generic prices remain separate dependencies. NAV helper calls perform internal on-chain work, so request count alone is not a latency guarantee.

For example, one wallet with 131 GM identities, three GLVs, one held GM and no GLV fits 134 share checks into one RPC at the default C=150. A recurring GMX stage takes four RPC requests (counts, shares, held identity, NAV) and one ticker request. An empty wallet takes two RPC requests and no ticker request. The catalog sizes in this example are illustrative; canonical counts can differ from HTTP listings.

This intentionally scans canonical share balances in batches rather than making many wallet-specific discovery requests. At these catalog sizes, hundreds of ERC-20 reads fit a few transport requests. It also detects existing positions on the first refresh and later transfers without a historical log scan. GMX alone does not enable the general wallet-event log reader.

## Valuation and failure semantics

GM/GLV shares are protocol rows under **GMX v2**. The share token contributes once as the component; a GLV's backing GM shares are used for NAV calculation and never added as extra wallet assets.

GM token NAV uses `MAX_PNL_FACTOR_FOR_TRADERS` and `maximize=false`. GLV NAV also uses `maximize=false`, with index-price inputs ordered exactly like its current on-chain market list. Both paths therefore select the Reader's lower valuation bound for the supplied reference prices. This is not a withdrawal execution quote or slippage estimate.

Oracle API `minPrice`/`maxPrice` values are already encoded in **10^(30 − token decimals)** units; they are passed unchanged to the Reader. A swap-only market's zero index address gets the unused zero index-price tuple. Prices must be positive, ordered, timestamped, no more than 60 seconds in the future, and within the configured `prices.max_price_age_seconds`. Duplicate accepted oracle addresses reject the response. Symbols are display labels and do not select quotes.

Reader output is a **30-decimal USD price per full share**, distinct from input scaling. It is rounded down to 18 decimal USD precision with integer arithmetic before conversion to the portfolio's Decimal representation. On-chain receipt decimals must equal 18. Source labels identify **GMX Reader · lower-bound NAV** and the oldest required oracle-input timestamp, rather than attributing this price to DefiLlama. GMX does not supply a DefiLlama-style confidence field; the internal eligibility value is not a statistical confidence estimate.

Oracle inputs are reference prices fetched separately, not historical quotes asserted to be from B. Pool/share quantities and Reader state remain pinned to B. No balance, composition or pool NAV is cached for later snapshots; directory identities alone are reused after a count check. Directory state commits transactionally with the snapshot.

Missing/stale/malformed oracle inputs, HTTP oracle failure, negative/zero/unrepresentable NAV, a reverted NAV helper or receipt-decimal disagreement leave the affected claim visible and unpriced, with partial portfolio coverage. Generic token-price quotes cannot make an explicitly failed GMX claim appear complete. A generic DefiLlama outage does not discard independently available Reader NAV.

Failed share/identity/composition RPC reads, inconsistent canonical identities, unknown or duplicate GLV markets, excessive directories and block/chain/hash mismatches reject the whole new chain snapshot and retain its predecessor. There is no fallback to `latest`, Ethereum contracts, a different chain, or zero-valued missing claims.

## Flow implementation map

Dependency execution and endpoint admission use [shared scheduling](../scheduling.md). The tasks below declare chain-specific work and state validation.

| Stage | Implementation | Dependencies |
| --- | --- | --- |
| Counts and page batches | [catalog.rs](../../../src/chains/evm/protocols/gmx/catalog.rs) | Read counts first, build all market/GLV page calls, batch through the shared Multicall limit, validate lengths/identities and cache addresses. |
| Shares, composition and NAV | [mod.rs](../../../src/chains/evm/protocols/gmx/mod.rs) | Wallet shares select held receipts; held GLVs select backing markets; canonical identities and oracle inputs precede Reader NAV. |
| Oracle HTTP | [prices.rs](../../../src/chains/evm/protocols/gmx/prices.rs) | One ticker response when shares are held, overlapping held-GLV composition reads. |
| ABI | [abi.rs](../../../src/chains/evm/protocols/gmx/abi.rs) | DataStore, Reader and GlvReader calls carried inside the chain RPC. |
