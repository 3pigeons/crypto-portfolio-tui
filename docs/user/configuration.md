# Configuration

[User guides](README.md) · [Minimal example](../../portfolio.example.toml) · [Advanced reference](config-reference.toml)

The default filename is `portfolio.toml`, relative to the current working directory. Use `--config /path/to/config.toml` for another name or location. Configuration is loaded at startup; restart after changing it.

## 1. List wallets

Each `[[wallets]]` entry has three required fields: a display `label`, a public `address`, and a list of `chains`. An address can select several compatible chains. Referenced chains are created with their defaults; you do not need matching chain sections.

```toml
[[wallets]]
label = "Solana main"
address = "YOUR_SOLANA_PUBLIC_ADDRESS"
chains = ["solana"]

[[wallets]]
label = "EVM main"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["ethereum", "base", "arbitrum", "avalanche", "bsc", "monad"]

[[wallets]]
label = "Cold EVM"
address = "0xANOTHER_40_HEX_CHARACTER_ADDRESS"
chains = ["ethereum", "base"]
```

Only explicitly selected chains are queried. The tool does not infer networks from an address or enable every EVM chain automatically. Add another wallet block for a different address or a different set of chains. Labels need not be unique; addresses must be unique within each chain. EVM address duplicates are detected regardless of capitalization.

| Identifier | Address / network | Refresh setting and default |
| --- | --- | --- |
| `bitcoin` | Mainnet P2PKH/P2SH, SegWit or Taproot address | `refresh_every_seconds = 60` |
| `solana` | Base58 Solana address | `refresh_every_slots = 100` |
| `ethereum` | 0x Ethereum mainnet address | `refresh_every_blocks = 5` |
| `base` | 0x Base mainnet address | `refresh_every_blocks = 25` |
| `arbitrum` | 0x Arbitrum One address | `refresh_every_blocks = 100` |
| `avalanche` | 0x Avalanche C-Chain address | `refresh_every_blocks = 100` |
| `bsc` | 0x BNB Smart Chain address | `refresh_every_blocks = 100` |
| `monad` | 0x Monad mainnet address | `refresh_every_blocks = 100` |
| `robinhood` | 0x Robinhood Chain address | `refresh_every_blocks = 500` |
| `hyperliquid` | Actual HyperCore main account or subaccount, not an API agent address | `refresh_every_blocks = 100` |
| `lighter` | Lighter wallet owner, not its API signing key | `refresh_every_seconds = 30` |
| `thru` | Thru betanet `ta…` account address | `refresh_every_slots = 100` |

For HyperCore or Lighter, add an ordinary wallet block with `chains = ["hyperliquid", "lighter"]` when the same address owns accounts on both. These track Core accounts, not HyperEVM token balances. Thru uses its own address format and its test balances stay unpriced.

Thru market lists are empty by default. Optional `chains.thru.protocols` settings can disable each reader, replace its market/pool addresses, or enable broader session discovery. Account-listing discovery is off by default because the public endpoint may reject it; wallet and bundled-market collection need no history scan. [Coverage](coverage.md#core-accounts-and-betanet) and [all settings](config-reference.toml).

Use `chains.thru.tokens.accounts` for custom-seed token accounts and `chains.thru.protocols.amm_pools` for known pools. Remove configured Thru perps markets from older files because that deployment was retired.

### Bitcoin addresses

Add each Bitcoin mainnet receive/change address you want to track as a wallet:

```toml
[[wallets]]
label = "Bitcoin"
address = "YOUR_BITCOIN_MAINNET_ADDRESS"
chains = ["bitcoin"]

# Optional: defaults work without an API key.
[chains.bitcoin]
api_url = "https://blockstream.info/api"
# Alternative compatible service: "https://mempool.space/api"
# api_url_env = "BITCOIN_API_URL"
refresh_every_seconds = 60
max_in_flight = 4
```

The total includes confirmed BTC plus net unconfirmed incoming/outgoing transfers. Details show both amounts. The reader requests indexed address summaries, without walking transactions or listing UTXOs. These free services have rate limits; requests use the shared adaptive retry controller. There is no automatic provider failover.

Only configured addresses are covered: extended public keys, descriptors, automatic change-address discovery, test networks, Lightning, tokens and Bitcoin DeFi are outside scope. An address is not a whole HD wallet. Bech32 addresses are canonicalized; Base58 case is preserved. The native asset filter identifier is `bitcoin:btc`. USD quotes use the shared reference-price settings under `[chains.bitcoin.prices]`; see the [reference](config-reference.toml) and [Bitcoin call flow](../developer/network/bitcoin.md).

## 2. Validate offline

```sh
crypto-portfolio-tui --config portfolio.toml --check-config
```

A valid config produces JSON such as:

```json
{"valid":true,"chains":{"base":{"wallets":1},"ethereum":{"wallets":1},"solana":{"wallets":1}}}
```

The check makes no network requests and writes no files. It validates the selected chains, address formats, duplicate assignments, protocol switches and bounds. It does not test endpoint availability, balances or API credentials. An error prints diagnostics to stderr and exits with code `1`.

## 3. Add overrides only when needed

A chain section affects every wallet assigned to that chain. You do not repeat the wallets there.

```toml
[chains.solana]
rpc_url_env = "SOLANA_RPC_URL"
refresh_every_slots = 100

[chains.ethereum]
rpc_url_env = "ETHEREUM_RPC_URL"
refresh_every_blocks = 5

[chains.base]
refresh_every_blocks = 50
```

All chains have public RPC/API defaults. To use a provider, set `rpc_url` directly or name an environment variable with `rpc_url_env`. If the named variable is set, it overrides `rpc_url`; if absent, the configured/default endpoint remains. Standard RPC environment names are not read automatically: declare the one you want in that chain section. Lighter has an `api_url` rather than an RPC endpoint.

Ethereum discovers token and receipt identities through Routescan, following every holdings page through `protocols.routescan_api_url`. This endpoint requires no key. Provider quotas still apply. Indexed quantities, decimals and prices are ignored; current quantities and ownership come from the configured canonical RPC block. Failed or incomplete inventories remain visible as incomplete discovery.

Requests to the same provider origin (scheme, host and port) share a queue across wallets and chains: a shared adaptive allowance initially permitting four responses in flight, bounded by a ceiling of 32, with each operation initially allowed four and an initial 100 ms sending interval that healthy replies gradually reduce. Successful replies grow the operation’s allowance; overload reduces shared and operation concurrency and the affected operation’s request rate; stricter configured adapter limits still apply. Related account reads can use a bounded burst and then wait for interval replenishment; each request still passes the same adaptive admission and state validation. HTTP 429s pause queued work according to `Retry-After` and reduce the request rate; it gradually recovers after throttling stops. Adding wallets increases loading time rather than increasing this request capacity. Persistent throttling or exhausted provider quotas can still fail after bounded retries; a failed refresh retains previous balances with their original timestamps. These limits apply within one running application.

Bootstrap and the first complete collection have no overall deadline. After a validated batch is published, each chain and wallet scope remembers its slowest successful collection duration for this session. Later collections use a progress allowance equal to twice the greater of that duration and the request timeout. Queueing and retries are part of the measured duration. Starting, completing or settling a request moves the progress deadline forward, so a larger refresh can take longer while it is making progress. Known admission/backoff waits extend the allowance by their elapsed union. A collector that stops making request progress can still time out. A deadline failure keeps the previous balances and clears that scope's baseline so its next collection can relearn. A different wallet scope starts with its own baseline; restarting the application clears all baselines.

The `i` panel shows stage, completed/active/queued requests, retries, known quota waits and elapsed time. Before a baseline exists it displays `learning baseline`; afterwards it shows the learned deadline. Optional global transport settings are:

```toml
[collection]
request_timeout_seconds = 30
maximum_retries = 128
```

Each HTTP attempt has a fixed timeout starting after queue admission and covering response-body transfer. The global transport setting supplies the request timeout for live collection. Successful small responses never shorten the timeout for a larger response. Interrupted JSON body downloads use the same bounded retry loop as request failures. HTTP and JSON-RPC overload responses share exponential backoff, honoring `Retry-After`; healthy responses restore the previous accepted pace, then eight healthy completed responses cautiously probe a faster rate. This controller learns from endpoint feedback without an API quota table. Ordinary failures stop after three attempts; overload retries stop after eight responses or the shared retry cap. Valid empty responses succeed, while permanent errors remain errors. The overall retry cap is shared by HTTP retries, explicit RPC retries and failed group members; existing per-request/round limits also apply. Unbounded bootstrap does not mean unbounded individual requests or retries.

Collection timing has one shared policy; there are no chain-specific acquisition cutoffs. Hyperliquid and Lighter retain the actual first financial response time and describe their full receipt interval, without inventing a common server cursor. HyperCore checks provider state timestamps at receipt, so time spent loading later responses does not turn an already received response into an upstream timeout. Solana retains the actual account-batch slot range without requiring one shared slot, and EVM collections still require final canonical validation.

Jupiter's optional `JUPITER_API_KEY` is read by default. The shared transport learns pacing independently of this credential; it is not a wallet key. Other optional provider credentials and their configuration are listed in the [advanced reference](config-reference.toml) and [network-call docs](../developer/network/README.md).

Refresh settings control publication cadence. `poll_interval_ms` separately controls head checks. Thru follows a live stream of finalized slots and uses this interval for fallback polling. A faster poll does not imply a balance refresh after every block. Initial collection always runs once. Quote-age limits are separate from refresh cadence.

### Slow startup with many Solana wallets

The app defaults to Solana’s shared public RPC at `https://api.mainnet-beta.solana.com`. Solana documents limits of **100 requests per 10 seconds per IP** and **40 requests per 10 seconds per IP for a single RPC method**. Discovering token accounts and DeFi positions for many wallets can hit these limits and delay the first snapshot while the app waits to retry. [Solana mainnet RPC limits](https://solana.com/developers/docs/references/clusters#mainnet-rate-limits)

If your Solana portfolio is slow to load, try a Helius mainnet RPC URL. Helius offers a free plan with its own request limits. Get your URL from Helius and keep it in an environment variable so the API key stays out of your config file. [Helius dashboard](https://dashboard.helius.dev/) · [Helius plan limits](https://www.helius.dev/pricing)

Add this setting to the existing `[chains.solana]` section in `portfolio.toml`, or create the section below your wallet entries.

```toml
[chains.solana]
rpc_url_env = "SOLANA_RPC_URL"
```

Set the variable in the shell where you run the app, using the full mainnet URL from Helius.

```sh
export SOLANA_RPC_URL='https://mainnet.helius-rpc.com/?api-key=YOUR_HELIUS_API_KEY'
crypto-portfolio-tui --config ./portfolio.toml --check-config
crypto-portfolio-tui --config ./portfolio.toml
```

## 4. Optional protocol and display settings

Supported protocol readers are enabled by default. Settings vary by chain; an unsupported field is an error rather than a silently ignored option.

```toml
[chains.base.protocols]
uniswap_v4 = false

[chains.solana.liquidity]
raydium = false

[tokens]
min_display_usd = "1.00"
ignore = []
include = []
allow = []

[chart]
others_below_percent = "1.0"

[activity]
transactions_per_wallet = 10
```

`min_display_usd` hides wallet dust without subtracting it from net worth. `ignore` excludes the identified wallet assets from totals; it cannot hide a protocol liability. `include` keeps an asset visible even when unpriced or small. `allow` permits pricing an otherwise unaccepted identity, but does not invent a price. Use mint/contract identifiers, not symbols. `others_below_percent` changes chart grouping only. `transactions_per_wallet` changes recent activity, not portfolio refresh frequency.

## Wallet assignments and overrides

Top-level `[[wallets]]` entries are the only wallet configuration format. `wallets` inside `[chains.<id>]` is rejected. Chain sections contain optional overrides, and each must have a wallet that explicitly selects that chain. Listing the same address twice on a chain is an error, including when capitalization differs for an EVM address.

A `chains` list belongs inside its wallet block. `[chains.base]` starts a separate table, so put all wallet blocks first for readability.

## Files and ownership

| File | Purpose |
| --- | --- |
| `portfolio.toml` or the path passed to `--config` | Your wallet assignments and overrides |
| `snapshots/` beside that config | Explicit durable historical captures; override with `--snapshots-dir` |
| `activity-cache.json` beside that config | Replaceable recent-activity cache |
| Path passed to `--record` | Optional JSONL recording of live updates |

The repository ignores root `portfolio.toml` and `config.toml`, the default snapshots directory and activity cache, and `*.jsonl` recordings. Add custom local paths to your ignore rules if you keep them inside the checkout. The app never needs private keys or a seed phrase. RPC and data providers receive the wallet-related requests documented in the [call flows](../developer/network/README.md); local execution does not make those requests anonymous.

### Optional Uniswap v4 NFT identity hints

All supported EVM chains accept a per-wallet NFT ID map under their protocol settings. This can resolve positions without an inventory API when you already know the IDs:

```toml
[chains.base.protocols.uniswap_v4_nft_ids]
"0xYOUR_40_HEX_CHARACTER_ADDRESS" = ["123", "456"]
```

IDs are strings (decimal or `0x` hexadecimal), not balances. The collector filters hints through canonical-block `ownerOf` reads, discards burned/transferred candidates and requires the exact current NFT count before reading pool quantities. Incomplete hints still need a compatible indexer. If inventory remains unavailable, Ethereum retains the previous complete batch; the other EVM chains keep custody as an unknown claim alongside other validated readers. A complete validated inventory is reused for the session and reconciled with current transfers. Each refresh still checks ownership and financial state. Unrelated wallet hints add no calls in a selected wallet scope.

Owners and IDs must be unique after normalization, IDs must be nonzero `uint256` values, and each owner's list must fit `max_positions_per_wallet`. The whole configuration is bounded to 1,000 hint owners and 10,000 IDs. Validate with `--check-config` before live use.
