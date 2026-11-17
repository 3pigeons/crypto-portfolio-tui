# Ethereum activity through Blockscout

The [Blockscout reader](../../../src/chains/ethereum/activity.rs) is enabled **only for Ethereum**. Arbitrum, Base and Robinhood have no explorer activity readers: they make no activity requests, and their old cached activity entries/errors are removed when the cache loads. Solana, Thru, HyperCore and Monad retain their native activity readers. Avalanche uses the separate keyless [Glacier reader](avalanche.md#recent-account-activity), and BSC uses [Binplorer](bsc.md#recent-account-activity) with its documented shared free key.

On **2026-11-07**, Arbitrum/Base/Robinhood public Blockscout APIs returned HTTP 403 challenges. BSC and Avalanche had no verified Blockscout endpoint in the official directories. These Blockscout activity integrations were removed at the user's request rather than requiring API keys; Avalanche was subsequently added through Glacier. Base's default Blockscout NFT discovery endpoint was also removed; configured custom NFT indexers remain optional, and unknown held v4 NFTs remain visible as unpriced claims.

## Endpoint and authentication

The default is **`https://eth.blockscout.com/api/v2`**, which passed a live keyless check. No API key is needed for this default in the observed deployment. Public-instance availability may change: [Blockscout documents per-instance APIs as deprecated](https://docs.blockscout.com/devs/apis).

Ethereum alone retains optional authentication/endpoint settings. If `BLOCKSCOUT_API_KEY` is explicitly supplied in the environment, it selects `https://api.blockscout.com/1/api/v2` and sends a sensitive Authorization: Bearer header. An explicit `api_url` wins over default selection. The app does not switch to a keyed service after an error or enable other chains based on key presence. Keys never enter URLs, config Debug output or the activity cache.

## Requests and order

1. **Startup:** construct the local Ethereum reader and resolve optional environment credentials. **Zero activity network calls.** No token registry, chain-ID RPC, balance RPC or explorer directory download is added.
2. **Open history (`t`) or refresh focused activity (`r`):** load the cache on first entry, then collect Ethereum wallets sequentially. Native-chain activity readers run independently under their own existing budgets. Historical snapshot selection and Tab navigation make no activity requests.
3. **For each Ethereum wallet:** GET `/addresses/{wallet}/transactions?sort=block_number&order=desc`. Omit `filter` so direct sender and recipient matches are included. The normal response contains up to 50 rows; retain the newest N, default **10**. Timestamps, status, fees and readable methods are already included. No per-entry lookup or block scan is needed.
4. **If fewer than N confirmed unique transactions exist and a cursor remains:** repeat the wallet GET with `next_page_params`. Allow only documented cursor fields: `block_number`, `index`, `inserted_at`, `hash`, `value`, `fee`, `items_count`. Empty cursor pages continue. Repeated cursors, conflicting duplicate hashes, out-of-order execution records or unrelated-wallet rows fail the refresh. Defaults: **16 pages and 30 seconds per wallet**, including queue wait, retries and parsing.
5. **Publish complete wallet lists:** skip pending entries with null block numbers, deduplicate boundary hashes and keep the latest N. Atomically replace the shared activity cache. The UI sorts all supported chains by newest known timestamp, with undated entries last. A failed wallet retains its old entries and fetch time while other wallets can update.
6. **Enter on a normal row:** **zero network calls**, since details are supplied by the list. An older cache row lacking details can GET `/transactions/{hash}`; verify its hash and wallet association before applying it.

Ethereum list/detail requests share one FIFO queue through HTTP retries and response-body reads. The queue is separate from portfolio RPC/protocol discovery transport. The shared HTTP layer retries HTTP 429 and server errors up to three attempts, respecting bounded Retry-After delays. Access failures remain visible, with no automatic provider fallback or access-challenge bypass. Provider error bodies and credential URLs are not echoed.

## Configuration

Existing configs need no changes for keyless Ethereum activity:

```toml
[activity]
transactions_per_wallet = 10
```

Optional overrides:

```toml
[activity.blockscout.ethereum]
enabled = true
# api_url = "https://eth.blockscout.com/api/v2"
# api_key_env = "BLOCKSCOUT_API_KEY"
max_pages = 16        # 1–64
timeout_seconds = 30 # 5–120, whole wallet operation
```

Other chain names under `activity.blockscout` are rejected. Set `enabled = false` to disable Ethereum activity. API base URLs reject query strings, fragments and embedded credentials; optional credentials use an environment variable. Restart after changing environment values.

## Scope and accounting

The feed contains direct sender/recipient transactions, including zero-value calls, failures and contract creation initiated by the wallet. Token receipts visible only in logs, internal transfers and smart-account UserOperations are not separately indexed. There are no `/token-transfers`, `/internal-transactions`, trace or per-token queries.

Method summaries describe calls, without asserting successful swaps or token transfers. Requested native value is not a net wallet delta. Display the explorer's actual fee in ETH; do not substitute gasUsed × gasPrice or a maximum-fee estimate. No explorer price field enters portfolio valuation. Explorer activity is indexer data, distinct from RPC-verified canonical portfolio quantities; normal list responses do not supply block hashes for independent verification.

## Validation

A live keyless check returned **10 Ethereum entries**, including timestamps/status/fees. Fixtures cover latest-N bounds, pagination and empty pages, duplicate boundaries, execution order, pending/failed/incoming records, actual versus estimated fees, cache retention, block labels, checked detail lookup, request serialization and optional authentication. Regression fixtures also check that other EVM wallets produce no activity requests/errors and their old cache entries are dropped.
