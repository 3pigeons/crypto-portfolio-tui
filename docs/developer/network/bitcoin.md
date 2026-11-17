# Bitcoin mainnet

[Network calls](README.md) · [Configuration](../../user/configuration.md#bitcoin-addresses)

The adapter reads native BTC balances for explicitly configured mainnet addresses. It uses indexed Esplora summaries, not transaction pagination or UTXO enumeration.

| Destination | Request | Lifetime |
| --- | --- | --- |
| `chains.bitcoin.api_url`, default `https://blockstream.info/api` | `GET /block/000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f` | Once per session after success; validate mainnet genesis ID and height zero |
| Same API | `GET /address/{address}` | Once per configured address on each refresh |
| `chains.bitcoin.prices.api_url`, default `https://coins.llama.fi` | `GET /prices/current/coingecko:bitcoin` | One shared current quote on each refresh |

`https://mempool.space/api` is a compatible configurable alternative. These public services need no API key for these requests, but are rate limited. Requests use shared HTTP origin admission, adaptive backoff, bounded retries and collection cancellation. There is no separate Bitcoin quota counter or automatic provider failover.

```text
local UTC timer -> refresh due (default 60s; no network head poll)
                         |
           mainnet genesis metadata, cached after success
                         |
                +--------+------------------+
                |                           |
       N address summaries          one BTC/USD quote
       bounded shared admission     common quote validation
                |                           |
       validate every response              |
                +-------------+-------------+
                              |
                 exact amounts and valuation
                              |
                 complete API-backed chain batch
```

For N addresses, a cold collection uses N + 2 HTTP requests; a warm collection uses N + 1, before retries. The genesis metadata check is a single known-object lookup, not a block scan. Independent balance and price requests can overlap; configured concurrency is a ceiling and shared transport can reduce admission after overload.

Amounts are integer satoshis:

```text
confirmed = chain_stats.funded_txo_sum - chain_stats.spent_txo_sum
pending   = mempool_stats.funded_txo_sum - mempool_stats.spent_txo_sum
total BTC = (confirmed + pending) / 100_000_000
```

Pending is signed. Incoming transfers, outgoing spends and unconfirmed outputs spent again therefore contribute their net effect. A transfer between configured addresses subtracts at the sender and adds at the receiver; network fees reduce the combined balance. Pending transactions may be replaced, confirmed or dropped. A total of zero with a pending outgoing transfer retains its details row.

Every required counter must be present and an unsigned integer. The returned address must match after mainnet checksum/network validation. Confirmed spending cannot exceed funding, and confirmed/projected balances must fit the possible BTC supply. Lifetime turnover counters may exceed the current supply. Malformed, missing or failed address responses reject the entire chain batch, preserving previous holdings and receipt times. A genuine zero summary succeeds. Missing/stale/low-confidence quotes preserve nonzero BTC as unpriced rather than inventing zero value.

The normalized wallet source is `Spot`, as with other API-backed wallet sources; its native asset identifier is `bitcoin:btc`. Each address retains its actual response receipt time. Sources and the chain snapshot leave state cursors unset: different addresses can observe different blocks and mempools, and atomic application publication does not imply one atomic Bitcoin state. The timer cursor controls cadence only. Freshness text and this coverage limitation remain visible in details.

This integration trusts the selected service's indexed summaries; it does not independently prove outputs or spendability. Only explicit addresses are covered. There is no xpub/descriptor/change-address expansion, testnet, Lightning, token/DeFi reader or recent-activity reader. USD quotes are separate current reference prices, not prices pinned to an API observation.

Implementation: [adapter](../../../src/chains/bitcoin/mod.rs), [summary validation](../../../src/chains/bitcoin/api.rs), [refresh join](../../../src/chains/bitcoin/refresh.rs), [fixture tests](../../../tests/bitcoin.rs).

API contracts: [Blockstream Esplora](https://github.com/Blockstream/esplora/blob/master/API.md), [official mempool SDK examples](https://github.com/mempool/mempool.js/blob/main/README-bitcoin.md).
