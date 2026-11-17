# Integration and valuation reference

[Developer guides](README.md) · [Architecture](architecture.md) · [Network flows](network/README.md) · [User coverage](../user/coverage.md)

Protocol accounting, discovery, conversion, freshness and deployment details. User setup and controls live in the [user guides](../user/README.md).

## Bitcoin mainnet

The native balance reader uses Esplora-compatible address counters: confirmed `funded_txo_sum - spent_txo_sum` plus signed mempool `funded_txo_sum - spent_txo_sum`. Amounts remain integer satoshis until normalized to eight-decimal BTC. Pending spends can be negative; the resulting balance must remain within Bitcoin's supply bound. Lifetime funded/spent sums are not capped as if they were current balances. All required counters and the returned address are validated; missing data never becomes zero.

One shared fresh BTC/USD reference quote values every address. A missing quote preserves visible unpriced BTC; a failed address read rejects the complete chain batch. No UTXO list or transaction history is fetched, and no signing or HD address discovery is implemented. API responses are not a common pinned Bitcoin state. See [the request graph and semantics](network/bitcoin.md).

## Hyperliquid Core

Configure `[chains.hyperliquid]` with actual main-account or subaccount addresses. No key, signing or trading permissions are needed.

```toml
[[wallets]]
label = "Main"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["hyperliquid"]

[chains.hyperliquid]
refresh_every_blocks = 100
poll_interval_ms = 1000
# Optional provider override, used only for the Core block-number precompile.
rpc_url_env = "HYPERLIQUID_RPC_URL"
# Perps cover all native/HIP-3 venues discovered at startup by default.
# Explicitly restrict coverage with: perp_dexes = ["", "xyz"]
```

Core spot holdings appear in wallet assets. Perp margin accounts, vault deposit equity, and delegated/undelegated/pending-withdrawal HYPE appear in protocol positions. Each perp row includes its contracts and exposure in details; equity already includes PnL, so notional and PnL are not added twice. Listed spot tokens are distinguished from independently verified tokens. Marks come from HyperCore's spot markets in USDC reference units; missing prices remain unpriced.

Unified and portfolio-margin accounts use spot as the trading-balance source of truth, with zero-contribution perp overview rows. Nonzero native borrow/lend positions remain explicitly unpriced pending reconciliation with spot totals. Legacy DEX-abstraction accounting is unsupported and retains the preceding snapshot.

Refreshes are triggered by **Core** blocks, read through the Core block-number precompile, not HyperEVM block numbers. The public Info API serves latest account state without a historical-block parameter. The TUI therefore labels it `latest API state`; it publishes all enabled responses together without claiming an exact common block. This adapter tracks Core rather than HyperEVM assets. See [the complete network call order and accounting rules](network/hyperliquid.md).

## Lighter Core

`[chains.lighter]` tracks spot balances, USDC trading-account equity with cross/isolated perpetual details, gross owned public-pool shares including LLP, and LIT staking/unstaking. Configure L1 wallet addresses; main accounts and subaccounts are discovered automatically. No API key or signing is needed.

```toml
[[wallets]]
label = "Main"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["lighter"]

[chains.lighter]
refresh_every_seconds = 30
# Optional public API override:
# api_url = "https://mainnet.zklighter.elliot.ai"
```

Spot holdings appear in wallet assets; trading accounts and pool shares appear in protocol positions. Trading equity includes its PnL once; notional and available margin are not added. Spot quotes use Lighter's asset index prices, with USDC as the USD reference. Pool shares use gross current share NAV before redemption/performance fees. Pool operator accounts do not count their entire AUM as the operator's holdings.

Type 4 pool shares appear under Staking: owned shares divided by total supply times current pool LIT backing. Rewards reflected in backing are included once. Pending LIT unstakes are counted separately at the LIT index price, retaining their unlock timestamps in milliseconds. Missing LIT prices and unsupported pool conversions remain unpriced. `tokens.ignore = ["lighter:2"]` excludes spot, staked and pending LIT.

Lighter uses a configurable time interval and latest API state, with no block-pinning claim. Each refresh publishes together and works with the existing chart, filters and durable snapshots. Non-USDC margin, binary options and non-LIT pending unlocks remain explicitly unpriced where reconciliation is unsupported. Recent Lighter activity is not integrated. The example configuration includes a clearly labeled public account; replace it with your wallet. See [Lighter endpoints and request flow](network/lighter.md).

## GMX v2 pools

GMX v2 **GM pools and GLV vaults** are enabled by default on Arbitrum and Avalanche. Share balances and Reader NAV use the same canonical block as the portfolio; oracle inputs come from the official GMX API. V1, perpetuals, staking, pending requests and external farm custody are excluded. See [GMX network calls and accounting](network/gmx.md). Set `gmx = false` in the chain's protocol settings to disable it.

## Avalanche C-Chain

`[chains.avalanche]` tracks native AVAX, curated/configured ERC-20 balances, Aave v3 plus legacy v2 supplies/debt, and directly owned Uniswap v3/v4 positions on **mainnet chain ID 43114**. Every quantity shares one canonical C-Chain block. Quotes use DefiLlama's `avax:{contract}` namespace and `coingecko:avalanche-2` for native AVAX; WAVAX and bridged/native stablecoins remain separate contracts.

```toml
[[wallets]]
label = "Avalanche"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["avalanche"]

[chains.avalanche]
rpc_url = "https://api.avax.network/ext/bc/C/rpc"
rpc_url_env = "AVALANCHE_RPC_URL"
refresh_every_blocks = 100
poll_interval_ms = 2000

[chains.avalanche.protocols]
aave_markets = ["v3-core", "v2-core"]
```

A labeled public lending sample is included in the local config. The official RPC accepts canonical block-hash reads but limits log ranges to 100 blocks; recurring transfer reconciliation uses that limit directly. Token identities load once at startup, supplemented by bundled Aave/core assets. Missing or stale quotes retain the existing unpriced behavior.

V4 defaults to keyless native Routescan NFT identity discovery. `chains.avalanche.protocols.uniswap_v4_indexer_url` can override it; unavailable or inconsistent identity pages leave current custody visible as an unknown/unpriced claim. X/P-Chain balances, native staking, Fuji, Benqi/Trader Joe positions, Morpho and Compound III are not covered by this profile. See [Avalanche calls, order and coverage](network/avalanche.md).

## Arbitrum One

`[chains.arbitrum]` tracks native ETH and curated/configured ERC-20 wallets, Aave v3, Compound III (USDC, USDC.e, USDT and WETH), Morpho Blue/Vaults V1/V2, and directly owned Uniswap v3/v4 positions on **chain ID 42161**. Every quantity shares one canonical Arbitrum L2 block; quotes come separately from DefiLlama's `arbitrum:{contract}` namespace, with `coingecko:ethereum` for native ETH. ARB is a separate ERC-20 asset.

```toml
[[wallets]]
label = "Arbitrum"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["arbitrum"]

[chains.arbitrum]
rpc_url = "https://arb1.arbitrum.io/rpc"
rpc_url_env = "ARBITRUM_RPC_URL"
refresh_every_blocks = 100
poll_interval_ms = 2000
```

The local configuration includes a labeled public lending sample. Startup loads Uniswap's chain-42161 token identities once, supplemented by a bundled core catalog. USDC and bridged USDC.e stay distinct by contract. Refresh cadence counts local L2 blocks; each Multicall uses ArbSys to check the actual L2 height because Solidity's `block.number` reports a parent-chain height. Nova and Sepolia RPCs are rejected.

The tested public Blockscout endpoint returned 403, so the v4 inventory URL is unset by default. Nonzero v4 NFT custody stays visible as an unpriced claim until a working `chains.arbitrum.protocols.uniswap_v4_indexer_url` is configured. Missing token/debt quotes stay unpriced under the existing freshness rules. GMX V1/perpetual/staking positions, Camelot, Pendle, farm custody/rewards and other Arbitrum-specific positions are not integrated yet. See [Arbitrum calls, order and coverage](network/arbitrum.md).

## Thru betanet

`[chains.thru]` tracks native THRU and fungible Token Program balances on **betanet, chain ID 2**, through a separate gRPC-Web adapter. Each refresh reads wallet accounts, owned token accounts and mint metadata at one requested slot, then publishes all wallets together. Addresses preserve their case and are checksum-validated.

```toml
[[wallets]]
label = "Betanet"
address = "taYOUR_CHECKSUM_VALID_WALLET_ADDRESS"
chains = ["thru"]

[chains.thru]
network = "betanet"
rpc_url = "https://rpc.betanet.thru.org"
rpc_url_env = "THRU_RPC_URL"
refresh_every_slots = 100
poll_interval_ms = 2000

[chains.thru.tokens]
extra = []     # Mint addresses; check each wallet's canonical seed-zero account.
accounts = []  # Explicit token accounts, including custom/nonzero seeds.
```

**Betanet holdings stay unpriced and add nothing to USD net worth.** Accepted native/configured balances remain visible in the wallet table; the USD chart has no test-token bars. The partial badge and unpriced count are intentional. There is no price-service request or assumed dollar parity for tUSD/THRUSD.

WTHRU is a bundled mint identity. Optional mint discovery (`discover_mints = true`) loads identities once per session. Configure custom-seed token accounts with `accounts` and AMM pool identities with `amm_pools`. Live CLOB positions remain a gap after the reset. See [Thru calls, snapshot checks and coverage](network/thru.md).

## Robinhood Chain mainnet

`[chains.robinhood]` tracks native ETH, Robinhood stock tokens and curated/configured ERC-20s, Morpho Blue and Vaults V2, and directly owned Uniswap v3/v4 positions on **chain ID 4663**. The issuer's asset identities load once at startup; on-chain quantities share one canonical local L2 block. DefiLlama quotes use `robinhood:{contract}`, with `coingecko:ethereum` for native ETH. Token-address prices already value one token, so issuer corporate-action multipliers are not applied again.

```toml
[[wallets]]
label = "Robinhood"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["robinhood"]

[chains.robinhood]
rpc_url = "https://rpc.mainnet.chain.robinhood.com"
rpc_url_env = "ROBINHOOD_RPC_URL"
refresh_every_blocks = 500
poll_interval_ms = 2000
```

The local config includes a labeled public stock-holder sample. Refresh cadence counts **Robinhood L2 blocks**, using ArbSys for the in-batch block guard because Solidity's `block.number` reports a parent-chain height. Testnet 46630 is rejected. Prices keep the existing 20-minute freshness limit, independent of refresh cadence; stock-market closures can leave quotes unpriced.

A working public v4 NFT inventory endpoint was not verified. Held v4 NFTs remain visible as unpriced custody claims until a compatible `chains.robinhood.protocols.uniswap_v4_indexer_url` is configured. Morpho V1 and Midnight, bridged holdings on other chains, and off-chain Robinhood brokerage positions are not included. See [Robinhood network calls, order and coverage](network/robinhood.md).

## BNB Smart Chain mainnet

`[chains.bsc]` tracks native BNB and curated/configured BEP-20/ERC-20 tokens, Aave v3, Venus Core and isolated lending pools, PancakeSwap v3 direct and MasterChef-held LPs, and Uniswap v3/v4. Quantities use one canonical **chain-56** block, with DefiLlama's `bsc:` prices and `coingecko:binancecoin` for BNB.

```toml
[[wallets]]
label = "BSC"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["bsc"]

[chains.bsc]
rpc_url = "https://bsc-rpc.publicnode.com"
rpc_url_env = "BSC_RPC_URL"
refresh_every_blocks = 100
poll_interval_ms = 2000
```

Venus supplies and debt include simulated interest accrual at the pinned block, including native vBNB and VAI liabilities. PancakeSwap v3 includes liquidity principal and trading fees with verified MasterChef beneficiaries; farm incentives are excluded. Both readers are enabled by default.

Morpho Blue and Vault V1 are disabled by default because the official discovery API rejects BSC. Configure specific Blue market IDs and Vault V1 addresses, or use a compatible discovery endpoint. Uniswap v4 NFTs remain visible as unpriced custody claims until a compatible inventory endpoint is supplied. PancakeSwap v2/Infinity, CAKE/XVS staking, Venus vault/spoke products and other BSC protocols are not integrated yet. See [BSC network calls, dependencies and coverage](network/bsc.md).

## Monad mainnet

`[chains.monad]` tracks native MON and native staking, curated/configured ERC-20s, Aave v3, Neverland lending and wrapped nTokens, Curvance lending and High Yield AUSD, Morpho Blue and Vaults V1/V2, and directly owned Uniswap v3/v4 positions through the shared EVM engine. Quantities share one canonical **chain-143** block. The official Monad token registry loads once at startup; quotes use DefiLlama's `monad:` namespace and `coingecko:monad` for MON.

```toml
[[wallets]]
label = "Monad"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["monad"]

[chains.monad]
rpc_url = "https://rpc2.monad.xyz"
rpc_url_env = "MONAD_RPC_URL"
refresh_every_blocks = 100
poll_interval_ms = 2000
```

Neverland covers its main market and the isolated Pendle AUSD, Pendle shMON and Yuzu markets. Curvance discovers its markets from the canonical on-chain registry, includes unpledged deposits and debt-only accounts, and simulates pending interest inside the pinned `eth_call`. Posted collateral is counted within supplied assets once. Both are enabled by default; set `chains.monad.protocols.neverland = false` or `curvance = false` to disable them. Unclaimed incentives and governance locks are not included.

Native staking is enabled by default (`chains.monad.protocols.staking`). Wallet-scoped `getDelegations` pages enumerate current validators; the `0x1000` precompile's `getDelegator` supplies active stake, the two pending activation amounts, and up-to-date unclaimed rewards for those validators. Each contributes once at the MON price. All getters use the portfolio's canonical block, and current enumeration is refreshed rather than retaining stale staking amounts. No genesis log scan, historical indexer or withdrawal-slot sweep is performed.

Pending withdrawals and rewards for fully exited validators are not discovered. An explicit native-staking coverage notice keeps the portfolio and saved captures partial, including when there are no current delegations. Valid current balances still publish and produce chart bars and partial snapshots. Missing claims are not represented as zero. Set `chains.monad.protocols.staking = false` to exclude this reader. Native staking does not expand liquid staking tokens or their protocol withdrawal claims. See the [official API](https://docs.monad.xyz/reference/staking/api) and [node getter/undelegation implementation](https://github.com/monad-crypto/monad/blob/main/category/execution/monad/staking/staking_contract.cpp).

The local config includes a funded public mainnet sample. No key is needed for the default RPC, registry, Morpho discovery or prices. A working keyless v4 NFT inventory service has not been verified: held v4 NFTs remain visible as **unpriced custody claims** by default. Configure a Blockscout-compatible `chains.monad.protocols.uniswap_v4_indexer_url` to resolve their principal and fees. See [Monad network calls, order and coverage](network/monad.md).

## Base mainnet

`[chains.base]` uses its own wallets and cadence, with the shared EVM pipeline pinned to **Base chain ID 8453**. No API key is needed for the default RPC, token list, Morpho API or prices.

```toml
[[wallets]]
label = "Base"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["base"]

[chains.base]
rpc_url = "https://base.drpc.org"
rpc_url_env = "BASE_RPC_URL"
refresh_every_blocks = 25
poll_interval_ms = 2000
```

Supported initially: native ETH and curated/configured ERC-20s, Aave v3, Compound III (USDC/WETH/USDbC/USDS), Morpho Blue and Vaults V1/V2, and directly owned Uniswap v3/v4 positions. The token list is filtered to Base; Base core identities are bundled separately. Wallet token balances are batched over that curated set, with direct canonical receipt checks for protocols. Base does not use Ethereum wallet indexers or Ethereum-only protocol deployments. DefiLlama quotes use `base:` identities, with native ETH using the shared ETH reference.

For v4, a blocked/unavailable public indexer leaves a visible unpriced NFT custody claim based on the same-block on-chain count; other Base balances remain available. The reader retries discovery rather than assuming zero liquidity. A working `chains.base.protocols.uniswap_v4_indexer_url` resolves those claims. Aerodrome and other Base-specific protocols, Aave v4 and Morpho Midnight are not integrated yet. See [Base network calls and supported coverage](network/base.md).

## Ethereum mainnet

Select `ethereum` in a top-level wallet's `chains` list. The following section describes mainnet deployment and valuation behavior. `ETHEREUM_RPC_URL` overrides the public [PublicNode endpoint](https://ethereum.publicnode.com/). No API keys are required for the default RPC, token list, or prices.

```toml
[[wallets]]
label = "ETH wallet"
address = "0xYOUR_40_HEX_CHARACTER_ADDRESS"
chains = ["ethereum"]

[chains.ethereum]
rpc_url = "https://ethereum-rpc.publicnode.com"
rpc_url_env = "ETHEREUM_RPC_URL"
refresh_every_blocks = 5
poll_interval_ms = 5000
multicall_batch_size = 150

[chains.ethereum.tokens]
registry_url = "https://tokens.uniswap.org"
extra = []

[chains.ethereum.prices]
api_url = "https://coins.llama.fi"
max_price_age_seconds = 1200
min_confidence = "0.90"

[chains.ethereum.protocols]
morpho = true
spark = true
maple = true
fluid = true
pendle = true
curve = true
convex = true
morpho_api_url = "https://api.morpho.org/graphql"
curve_api_url = "https://api.curve.finance/v1/getPools/all/ethereum"
pendle_api_url = "https://api-v2.pendle.finance/core/v2/markets/all"
curve_positions_api_url = "https://prices.curve.finance/v1/liquidity/ethereum"
convex_api_url = "https://curve.convexfinance.com/api/curve/pools"
routescan_api_url = "https://api.routescan.io/v2/network/mainnet/evm/1/etherscan/api"
pendle_positions_api_url = "https://api-v2.pendle.finance/core/v1/dashboard/positions/database"
aave = true
aave_markets = ["v3-core", "v3-lido", "v3-etherfi", "v2-core"]
uniswap_v3 = true
uniswap_v4 = true
uniswap_v4_indexer_url = "https://eth.blockscout.com/api/v2"
uniswap_v2_pairs = [] # Explicit canonical pair contracts; [] disables v2 reads.
compound_v3 = true
compound_markets = ["usdc", "weth", "usdt"]
max_positions_per_wallet = 1000
```

**Bootstrap** checks that the RPC is Ethereum mainnet (chain ID 1) and loads the [Uniswap default token list](https://github.com/Uniswap/default-token-list) once per session, taking only its mainnet entries, supplemented by `data/ethereum-core-tokens.json` for stETH, wstETH, rETH, eETH, weETH, USDe, and sUSDe. Those core addresses come from the primary [Lido](https://docs.lido.fi/deployed-contracts/), [Rocket Pool](https://docs.rocketpool.net/liquid-staking/via-rp.html), [ether.fi](https://etherfi.gitbook.io/etherfi/developers/contracts-and-integrations/deployed-contracts), and [Ethena](https://docs.ethena.fi/technical-design/key-addresses) deployment directories. This is a curated discovery/acceptance set, not an audit guarantee. The list is not an on-chain inventory of every wallet token: contracts outside that combined catalog are not enumerated or counted as hidden airdrops. Add known contracts to `chains.ethereum.tokens.extra` to inspect them. Global `tokens.include` and `tokens.allow` Ethereum addresses are also inspected; `include` affects visibility, while `allow` explicitly permits an unlisted asset to be priced. Addresses and filters normalize to lowercase; duplicate wallets are rejected regardless of capitalization. A failed list load stays cached until restart and marks coverage partial, while native ETH, the bundled core tokens, and explicit contracts can still be read.

The engine shares raw registry downloads across EVM chains using the same URL; parsing and token acceptance remain chain-specific. Enabled Curve/Pendle catalogs start alongside registry and network bootstrap.

**Recurring refresh** reads the selected block header, discovers protocol positions and their dependencies, then batches native ETH and candidate ERC-20 `balanceOf` calls through [Multicall3](https://github.com/mds1/multicall3). When wallet inventory is available, accepted ERC-20 candidates are narrowed to its identities and explicit token overrides; native ETH is always read. Canonical receipt/accepted-token transfers keep this set current between refreshes. Without a usable inventory, the existing curated wallet balance check remains available with discovery notices. Only nonzero wallet balances and protocol legs need on-chain metadata; contracts and prices are deduplicated across wallets and protocols. All batches use that same [EIP-1898 canonical block hash](https://eips.ethereum.org/EIPS/eip-1898), with per-batch chain-ID and block-number checks. Chunks run sequentially on the RPC; advancing heads do not mix block state. Morpho wallet APIs run up to four at a time alongside independent protocol RPC work. DefiLlama price chunks run up to two at a time after identifying quantities; the block's canonical hash is checked again, and all wallets and protocols publish together. A failed protocol read, chunk, wrong chain/block, or reorg retains the previous complete Ethereum snapshot. Individual reverted wallet ERC-20 calls produce explicit unknown-coverage notices; missing/invalid token decimals retain the holding as unpriced with its exact raw balance in details.

Prices use [DefiLlama's current-price API](https://github.com/DefiLlama/api-docs/blob/main/llms-free.txt), in batches of 50 nonzero accepted, non-ignored assets. Native ETH uses `coingecko:ethereum`; ERC-20s use `ethereum:<contract>`. No stablecoin is assumed to be $1. Quotes must be positive, meet the configured confidence threshold, and have a timestamp within the configured age, allowing up to 60 seconds of future clock skew. An explicit price-decimals field must agree with the same-block on-chain decimals. These are current reference quotes, separate from the balance block; JSON `price_source` and details retain quote timestamps/confidence rather than inventing a price block. `max_price_age_seconds` is independent of `refresh_every_blocks`. Missing or rejected prices stay unpriced and obey the existing display controls.

Native ETH and WETH stay separate assets. Quantities use integer uint256 reads converted to exact decimal strings, supporting up to 28 decimal places and the shared decimal representation's precision; unsupported quantities remain unpriced. Ethereum and Solana retain independent schedules. Their latest snapshots sum into the headline; tables, chart history, and the expandable Others legend follow the selected chain and wallet.

Ethereum protocol coverage:

- **Morpho**: Blue supply, collateral, and borrowing, plus Vault V1/V1.1 and V2 shares. The user API supplies market IDs and vault addresses; canonical factories and the hash of on-chain market parameters verify their identities. Blue's IRM view, Taylor interest accrual, protocol fee dilution, virtual shares, and upward debt rounding determine current quantities. A fee-recipient wallet also includes newly accrued fee shares. Recognized vault collateral is converted to its underlying asset without changing its collateral/debt role. Merkl incentives and Morpho Midnight fixed-term positions are excluded. Discovery can lag positions newly indexed by Morpho. [API](https://docs.morpho.org/developers/api/morpho/), [deployments](https://docs.morpho.org/developers/contracts/addresses/), [Blue accounting](https://github.com/morpho-org/morpho-blue).
- **Spark / Sky**: mainnet spUSDC, spUSDT, spETH, spPYUSD, sUSDS, stUSDS, legacy sUSDC/sDAI, and SparkLend deposits/collateral/debt. Spark withdrawal intents are shown in details; the requested shares remain in the owner's wallet and are not added again. Details include the vault's `maxWithdraw(account)` when available, separate from position value. Sky CDP/Lockstake loans and governance staking are outside this reader. [Spark registry](https://github.com/sparkdotfi/spark-address-registry), [savings contracts](https://docs.spark.finance/integrators/spark-vaults-v2), [intent accounting](https://github.com/sparkdotfi/spark-savings-intents).
- **Maple / Syrup**: syrupUSDC, syrupUSDT, and syrupUSDG wallet shares, pending withdrawal escrow shares, and shares available for manual redemption. `convertToExitAssets` includes unrealized impairments; older pools derive the same NAV from total assets minus unrealized losses divided by share supply. Pending claims are separate from wallet shares and counted once. Position value does not imply immediate liquidity. Drips and SYRUP staking rewards are excluded. [Asset integration](https://docs.maple.finance/integrate/ethereum-mainnet/asset-integration), [queue implementation](https://github.com/maple-labs/withdrawal-manager-queue).
- **Fluid**: factory-listed lending fTokens, directly owned vault NFTs, and direct DEX supply/debt records. Vault NFT enumeration is already wallet-specific. Lending fToken shares use the shared wallet inventory. Direct DEX supply/borrow records still check the canonical DEX list in a Multicall batch: the documented lending API does not establish coverage of those non-ERC-20 records, and the DEX liquidity events do not index the account owner. The canonical resolver applies interest, dust-debt, and liquidation adjustments. Smart collateral/debt shares expand using real token quantities per share; imaginary reserves never enter net worth. Unsupported resolver output fails the refresh rather than treating liabilities as zero. Separate lending incentives and third-party vault custody are excluded. [Contracts and resolvers](https://github.com/Instadapp/fluid-contracts-public).
- **Pendle**: wallet PT, YT, SY, and LP balances, accrued YT interest, and claimable PY/SY/LP rewards, including residual claims after principal is transferred or redeemed. Canonical market factories and token links verify the directory. Principal uses the same-block SY exchange rate or a 30-minute on-chain TWAP in accounting-asset units; a missing/unready oracle leaves the affected principal unpriced. Expired markets use the oracle's maturity behavior, including zero YT value. Reward simulations use isolated `eth_call`s so simulated transfers never increase another wallet balance. Points, Boros positions, and third-party Penpie/Equilibria custody are excluded. [Market/oracle contracts](https://github.com/pendle-finance/pendle-core-v2-public), [API directory](https://docs.pendle.finance/pendle-v2-dev/Backend/ApiOverview).
- **Curve / Convex**: Curve LPs in wallets and gauges, recursively expanded metapools, Convex deposit receipts and reward-pool custody, claimable CRV, and standard extra rewards. Curve balances and LP supply are read on-chain, with both legacy signed-index and modern unsigned-index getters supported. Gauge CRV integrals minus already minted amounts retain residual claims after a full exit; active gauge checkpoints are simulated through `eth_call`. Convex rewards remain tracked after staked principal reaches zero. Rewards are separate rows, so an unpriced reward token does not erase priced principal. Legacy gauge reward mechanisms outside the standard interfaces and unrecognized reward-token wrappers remain outside coverage/unpriced. CVX that would be minted on claim is excluded until minted because cliff/cap accounting can change with other claims. [Curve pool directory](https://api.curve.finance/v1/getPools/all/ethereum), [Convex contracts](https://github.com/convex-eth/platform).
- **Aave**: V3 Core, Lido, and EtherFi markets, plus V2 Core, using the [canonical address book](https://github.com/aave-dao/aave-address-book). Fresh `getUserConfiguration` bitmaps select collateral and borrowed reserves; indexed aToken identities additionally select unpledged deposits. V3 reserve IDs are resolved on-chain to handle dropped/reserved slots; V2 uses its dense reserve list. Full reserve and aToken directories are metadata, not per-reserve balance scans. Only selected reserves get receipt mappings and `getUserReserveData`, retaining stable/variable debt and interest-accrued deposits even when a wallet index omits debt tokens. The account debt summary is checked against the selected debt legs. The details retain Aave's oracle health factor and liquidation threshold; reference-price LTV uses pledged collateral only.
- **Compound III**: mainnet USDC, WETH, and USDT markets from [Compound's deployment directory](https://github.com/compound-finance/comet/tree/main/deployments/mainnet). A same-block `userBasic` summary selects occupied collateral slots before reading asset definitions or balances. Extended Comet collateral slots 16–23 use its reserved byte. Empty accounts skip per-asset queries; active accounts retain interest-accrued base supply/borrowing checks. Unclaimed COMP rewards are excluded.
- **Uniswap v3**: automatically enumerates position NFTs directly owned by each wallet, checks ownership and the canonical factory/pool, and values current principal plus accrued fees and owed tokens. Integer Q96/Q128 calculations follow [Uniswap v3 core](https://github.com/Uniswap/v3-core). Owed tokens may include previously removed principal awaiting collection. Enumeration is bounded by `max_positions_per_wallet`; exceeding the limit fails the refresh visibly.
- **Uniswap v4**: discovers directly owned NFTs and values core principal plus accrued fees using the canonical [PositionManager and StateView](https://developers.uniswap.org/docs/protocols/v4/deployments). Native ETH pools use 18 decimals and the ETH quote; ETH and WETH stay separate. Core position keys use the position manager as owner and the NFT ID as salt. V4 fee amounts retain uint256 precision. NFTs with custom hooks show their core components but remain unpriced because hook-specific withdrawal accounting is not implemented. External hook/subscriber incentives are excluded.
- **Uniswap v2**: add canonical pair addresses to `uniswap_v2_pairs`. Ownership shares, pool token balances, reserves, and pending protocol-fee dilution determine redeemable underlying amounts. Pair identity is checked against the canonical factory. Automatic v2 pair discovery, NFTs/LP shares held by staking or vault contracts, and native validator stake are not covered.

V4's NFT count and manager checks run early; any required Blockscout HTTP discovery then overlaps the other protocol reads and wallet-index APIs. Same-block ownership and pool quantities are read after that discovery joins. V4's NFT contract does not expose wallet enumeration. At bootstrap, wallets with a nonzero on-chain NFT count page through [Blockscout's owner-filtered token instances](https://github.com/blockscout/agent-skills/blob/main/blockscout-analysis/references/blockscout-api/tokens.md) or configured [native Routescan holdings](https://docs.routescan.io/api/addresses), using only token IDs. Native bases end in `/v2/network/mainnet/evm/<chain-id>`; the reader filters manager/chain, sends only opaque cursors back to that endpoint, and shares the paced Routescan queue. Exact on-chain cardinality permits skipping later unrelated-collection pages before the ownership checks. Later refreshes update those IDs from ordered ERC-721 transfer logs, including replacement NFTs when the total count stays unchanged. The reader rechecks the on-chain count and each `ownerOf` at every snapshot block; a count mismatch triggers indexer discovery again. Indexed balances, liquidity, prices, NFT metadata, and image URLs are ignored. An indexer outage affects a refresh only when rediscovery is required. Lag, incomplete pages, duplicates, and ownership mismatches retain the previous complete snapshot. Zero-count wallets skip the indexer. Pool state and range fee growth are deduplicated across NFTs and wallets. The public Ethereum discovery endpoint requires no API key; `uniswap_v4_indexer_url` accepts a compatible Blockscout v2 base or native Routescan base. Avalanche defaults to its working keyless native endpoint; other services can require access. Enumeration shares the `max_positions_per_wallet` bound and stops after at most 100 discovery pages per wallet.

Protocol receipts are removed from wallet totals when the corresponding reader is enabled: Aave aTokens/debt tokens, Compound Comet receipts, and recognized Uniswap receipts. Turning off a reader also turns off its receipt replacement. Aave and Compound reserve catalogs are accepted underlying sets; an arbitrary Uniswap pool does not make its tokens trusted. Unlisted LP underlyings need an explicit `tokens.allow` entry. Wallet mint filters cannot hide lending collateral or debt. Missing, stale, or incompatible quotes for any nonzero protocol leg leave the whole position unpriced, preserving liabilities rather than assuming zero debt. Supported Curve, Convex, and Pendle rewards appear in separate rows; external incentive programs outside the coverage above are excluded.

The shared vault reader checks wallet shares only for indexed receipts, explicitly configured receipts, newly added canonical receipt contracts, or wallet-specific Morpho API discoveries. Spark withdrawal intents and all three Maple withdrawal queues remain queried by wallet regardless of current shares, preserving claims after full exits. Vault, Curve, and Pendle receipts in supported custody are also replaced with underlying claims, including recognized receipts used as collateral elsewhere. Receipt conversion preserves the asset/debt role, follows nested shares/metapools with an eight-layer bound, and does not count the receipt again in wallet totals. Curve and Pendle API catalogs load once into shared bootstrap state, alongside the RPC pipeline; API balances, TVL, APY, and prices are ignored. Restart to reload those identity directories. Morpho user discovery runs each refresh. Convex loads its public pool directory once and verifies only candidate pool identities against the canonical Booster. A candidate missing from the API directory can be resolved through its indexed Booster deposit PID or its reward contract’s canonical operator/PID. Periodic Booster deposit events discover new pool IDs. Extra reward directories are checked for additions on relevant pools.

Ethereum discovery has three phases:

1. **Bootstrap:** load protocol catalogs and wallet identity indexes alongside the independent RPC pipeline. [Routescan holdings](https://docs.routescan.io/api/etherscan/tokens) supplies held token addresses through sequential pages, while its [log index](https://docs.routescan.io/api/etherscan/logs) supplies wallet-specific Deposit/Staked history through the selected block. These discover transferable Curve LPs, gauge custody and previously exited positions that may still have rewards. Convex's [public pool directory](https://curve.convexfinance.com/api/curve/pools) supplies candidate receipt/reward mappings; only selected pools are verified on-chain. Pendle uses its [wallet dashboard](https://api-v2.pendle.finance/core/docs) with `filterUsd=0`, including open/closed markets and SY identities. The Curve wallet endpoint is an additional hint; token inventory reconciles holdings such as 3Crv that this endpoint can omit. API balances, event amounts, prices and USD values never enter valuation. **Curve, Convex and Pendle never scan their full protocol catalogs for balances or claims, including as an API-error fallback.** Malformed, stale, truncated or unavailable indexes produce visible incomplete-discovery notices, retain the available candidates and retry on subsequent refreshes. Bootstrap indexes are reused after discovery completes; incomplete discovery retries its bootstrap on subsequent refreshes. Deposit/Staked history covers balanced ranges of at most 16 million blocks; the address-filtered Booster query covers the full interval. Event types run concurrently, with up to two independent ranges per type and sequential pages within each range. Holdings pages and event requests share an adapter concurrency ceiling of five and the adaptive HTTP controller. Each event type retains a work cap of 25 requests across ranges and pages of 1,000 events; timing and retries use the shared transport without separate API acquisition limits. Explicit no-logs responses are accepted only with an empty array; actual index failures retain coverage notices with their cause. Optional hints use the ordinary bounded transport retries; failed discovery remains visibly incomplete. The default Multicall chunk is 150 reads, configurable up to 500. Hash pinning, per-batch context guards and the final canonical-block check apply at every size.
2. **Periodic discovery:** a shared wallet activity reader follows incoming/outgoing ERC-20 and ERC-721 transfers plus supported deposit, staking, withdrawal, and reward events. Events select contracts and position IDs; event amounts never determine portfolio quantities. Unrelated/spam-token events are ignored.
3. **Periodic valuation:** read current quantities only for relevant Curve gauges, Convex pools, Pendle markets, and v4 IDs. Known outstanding claims remain relevant after principal reaches zero and stop being queried once cleared. Reverted receipt balances retain explicit unknown-coverage notices and are retried. Prices, balances, debt, conversion rates, and accrued rewards are freshly read for each snapshot.

Discovery state contains identities and cursors, never cached quantities, and commits only after the full snapshot passes its canonical-block check. A failed read cannot advance its checkpoint. A changed baseline hash or backwards block resets discovery. Monad prefers `eth_queryLogs` for the full catch-up interval, following cursor pages with hash/filter checks; unsupported methods select the session-cached `eth_getLogs` fallback. Standard log queries normally cover up to 2,000 blocks; a gap over 10,000 blocks triggers bootstrap. If a public provider rejects multi-block wallet queries, the reader retries individual blocks and remembers that mode. In single-block mode, gaps over 64 blocks trigger bootstrap to bound request counts. Wallet indexes can lag recently transferred or opened positions; periodic discovery follows on-chain activity after the bootstrap block. These caches last for the process; restarting performs bootstrap again. Standard fallback requires wallet-topic `eth_getLogs` queries for at least one block. All portfolio RPCs require hash-pinned `eth_call` and block headers.

## Refresh and valuation

Configure `refresh_every_slots` in `[chains.solana]` (default 100 slots). The initial refresh discovers accounts, reads balances, fetches prices, and publishes once. Following refreshes run after at least X slots from the returned wallet snapshot slot, or from the attempted head if no snapshot was obtained. `poll_interval_ms` controls how often `getSlot` is checked. Skipped slots count toward the interval. Slow reads coalesce missed intervals; the tracker does not replay historical snapshots. Manual refresh resets the baseline. Other chains use their own cursor semantics with the shared engine.

Session startup and recurring work have separate entry points:

- **Bootstrap** loads Jupiter's verified registry once per session, sharing the result (including failure) across tasks. Bootstrap starts alongside head polling and discovery. The static NAV address directory loads locally once. Kamino strategy, Save reserve and JupLend Earn market addresses are bootstrapped lazily from sliced receipt-mint directories; known receipt mappings and already checked misses are reused across refreshes; a newly seen unmatched mint reloads its relevant directory. Cached mappings never supply quantities; matched strategy state and its dependencies are read again for each refresh. RPC batch support is learned on the first large snapshot and an unsupported result is remembered for the session.
- **Recurring refresh** rediscovers wallet inventory and protocol positions, resolves dependencies, reads all required account batches, refreshes prices, and publishes one update. Kamino's indexed API runs alongside the entire on-chain pipeline and does not delay the start of Jupiter pricing. Scheduled and manual refreshes use this same path.

Each recurring refresh follows this pipeline:

1. Discover wallet token accounts for both token programs. Protocol/NAV tracking requests `jsonParsed` inventory and reuses its mint/owner hints, avoiding a second fetch of every token account. Unparsed discovery entries fall back to bounded account reads. The wallet-only path with protocol/NAV tracking disabled uses zero-length address slices. These preliminary quantities are discarded.
2. Start wallet-authority discovery (Meteora DLMM, Project0, native stake, Save obligations and Kamino farm users) alongside token inventory. Batch native wallet/held-mint accounts with derivable NFT positions, JupLend NFT metadata, JUP staking accounts and known held-token NAV pools. Only remaining fungible LP authority probes need a subsequent account read. Once the probes and owner scans finish, run LP, lending and receipt/strategy completion concurrently. Raydium scans overlap Orca bundle reads; Save's sliced receipt-directory scan overlaps Kamino farm-state reads. All program scans still enter one serialized queue across adapters, including retries. One shared dependency resolver unions/deduplicates pool, market, strategy, bank, mint, vault, reserve, tick/bin array and liquidation-branch addresses into account chunks of 100. Later rounds fetch only newly revealed dependencies; Clock is fetched only in the final snapshot. Kamino Liquidity, Save and JupLend Earn use session receipt-address directories, with new unmatched mints triggering a reload; quantities always come from the final state. See the [ASCII call graph](network/solana.md#first-startup-actual-order).

3. Once dependencies are known and the bootstrap registry is available, **overlap** the final account snapshot with Jupiter pricing for discovered, accepted mints and protocol liabilities. Known receipt tokens are unwrapped and excluded from independent wallet pricing. Jupiter batches contain at most 50 mints, respecting its [documented request limit](https://developers.jup.ag/docs/price) and the shared adaptive admission policy. Prices remain reference quotes fetched separately from the account state.
4. Read wallet accounts, active token accounts, LP/lending positions, Clock, and NAV dependencies in **one final snapshot round** using `jsonParsed`. Up to 100 addresses use one `getMultipleAccounts` call. Larger inventories submit chunks together using a JSON-RPC batch, or concurrent calls when the provider rejects arrays. Each chunk reports its own observed `context.slot`; different slots are accepted without alignment retries. Ownership, closed positions, balances, interest and fee growth use these final reads, with the cross-slot consistency limitation described below. A changed or missing position dependency rejects the refresh; an unavailable optional NAV pool leaves only its token unpriced.
5. Parse the final snapshot and reconcile its required price mints against those already requested. Fetch any additional mints before valuation. An omitted quote remains unpriced and is not repeatedly requested in that refresh. Check quote freshness against a new head, compute NAV fallbacks, and multiply prices by the final quantities.
6. Publish the chain's complete update once all required work has finished. Discovery and prefetched prices never incrementally change rows, totals, or history. A failed read retains the previous chain snapshot and exposes the error.

All RPC branches and transport retries use the shared adaptive endpoint controller. Expensive `getProgramAccounts` scans share a serial logical-operation lane while account reads can progress independently. `max_in_flight` bounds adapter concurrency; sending rate and cooldowns follow provider feedback without a separate scan-rate window or API quota table. Ordinary requests start conservatively, while related snapshot reads can use a bounded burst. The controller reduces rate/concurrency after overload and gradually recovers after accepted responses. The configured concurrency ceiling remains explicit:

```toml
[chains.solana.rpc]
max_in_flight = 8
```

`minContextSlot` is a lower bound, not a way to pin a historical slot. Discovery identifies accounts; final quantities are reread at or above the completed discovery bound. With protocols or NAV fallback enabled, zero-balance token accounts are omitted from the final inventory and are rediscovered if funded later. The wallet-only path with NAV fallback disabled also includes zero-balance token accounts.

Final account reads use chunks of at most 100 addresses. Every chunk must have a valid context, complete account count and matching JSON-RPC ID. Different chunks can observe different slots. Successful chunks are retained once without retrying to align banks. Explicit array rejections select individual requests under shared adaptive admission. HTTP/RPC overload and transport failures use bounded retries; only pending minimum-context-slot chunks are reread, with up to four account-read attempts. Incomplete or invalid data retains the previous committed chain state.

This is a known Solana consistency limitation: balances, liabilities and protocol quantities can span slots, so the total is not an atomic chain snapshot. The status panel reports this under coverage. Multi-slot sources have `state_cursor: null` and an observed slot range in freshness text; the chain's shared `snapshot_cursor` remains unset. The scheduling cursor uses the latest observed slot. Single-slot results can report their actual shared observation. Indexed Kamino retains its independent API freshness. `price_usd` and `price_slot` describe separate current reference prices rather than historical quotes pinned to the account observations. Confirmed commitment is the default; finalized is configurable.

Wallet assets include native SOL plus SPL and Token-2022 accounts. Accounts with the same mint are combined; native SOL and wrapped SOL are combined under the wrapped SOL mint. Amounts are parsed from integer token units using decimal arithmetic, never floating point. The implementation supports up to 28 decimals and reports unsupported precision. Token-2022 uses nominal raw units: interest-bearing/scaled-UI mint multipliers are not applied, and encrypted confidential balances cannot be read. Rent locked in ordinary token accounts, market valuations of ordinary NFTs, and protocols outside the coverage below are not included. Recognized LP NFTs are receipts for the underlying position, rather than independently priced assets.

The priced net worth is:

```text
Σ non-ignored, accepted and priced wallet balances
  + Σ native stake-account lamports valued as SOL
  + Σ Jupiter governance stake principal and pending withdrawals valued as JUP
  + Σ LP/vault principal and claimable trading fees valued in underlying tokens
  + Σ JupLend, Project0, and Save collateral USD
  − Σ JupLend, Project0, and Save debt USD
  + Σ Kamino lending/Multiply collateral USD
  − Σ Kamino lending/Multiply debt USD
```

Kamino obligations are counted once. Loans with an unknown collateral or debt value remain unpriced. Kamino indexes positions and caches prices; refreshing every X slots does **not** mean Kamino data is current to the wallet balance slot. Its indexed quantities and values are independently indexed rather than part of the RPC account reads; an on-chain Kamino lending reader is needed to replace indexed lending/Multiply quantities. Kamino Liquidity uses the separate on-chain reader described below. The TUI reports indexing slots, positions/prices freshness, missing indexing, and API errors. Data older than five minutes is marked stale. Stale indexed values can remain in the displayed subtotal with a PARTIAL status; inspect details before treating them as current. Other Kamino products remain outside coverage; if the API reports such positions, a coverage notice appears.

An empty lending/Multiply array with `indexed: false`, null position/price timestamps, a positive `appliedSlot` and no section errors is a valid empty result, without indexing/freshness warnings. Kamino's [portfolio API contract](https://api.kamino.finance/openapi/json?openapi=3.0.0) defines `appliedSlot` as covering all position changes through that confirmed slot. Missing bounds, upstream errors and nonempty sections retain the existing checks; malformed arrays/errors fail the refresh. HTTP failures preserve the preceding portfolio snapshot.

## Staking token prices

Fresh Jupiter Price V3 quotes take priority. Some verified liquid staking tokens trade infrequently: their `blockId` can be hours old even though Jupiter returns them. With `nav_fallback = true` (the default), recognized SPL/Sanctum stake pool tokens and Infinity (INF) can instead use their on-chain redemption NAV in SOL multiplied by a **fresh** Jupiter SOL quote. This applies to accepted wallet tokens and underlying components in Project0, lending, and LP positions. It does not relax token verification or debt valuation rules, and never assumes a stablecoin is worth $1.

Pool state, mint, and Clock come from the same final bank S as balances. Stake pools must have updated for the snapshot epoch; their published lamport balance and recorded share supply determine NAV. Pool owner, mint, token program, and withdraw-authority PDA are checked. Infinity V2 projects its deferred yield release to S using the program's Q63 rounding, excludes unreleased rewards and protocol fees, and validates its canonical state/mint. NAV is before redemption fees and is not a market execution quote. Disabled/rebalancing pools, unsupported layouts, stale checkpoints, or a missing/stale SOL quote leave the affected token unpriced. Details and JSON `price_source` identify the valuation, state slot, and base quote slot; `price_slot` is the oldest contributing slot.

`data/stake-pools.json` is an address directory drawn from Sanctum's [archived LST list](https://github.com/igneous-labs/sanctum-lst-list), not a price or verification registry. It covers 241 pool mappings, including BulkSOL, compassSOL, picoSOL, and bbSOL. New pools need a directory update. Layouts and math follow the primary [Sanctum SPL stake pool](https://github.com/igneous-labs/sanctum-spl-stake-pool) and [Infinity programs](https://github.com/igneous-labs/inf-1.5). No additional API key is needed. Set `nav_fallback = false` to require Jupiter market quotes only.

JupLend Earn receipts are shown by receipt symbol and underlying (for example, `Earn JUICED (JupUSD)`). Details retain the receipt mint and exact share balance. Those shares are converted once into their interest-bearing underlying claim and removed from raw wallet rows to prevent double counting; the underlying requires its own fresh quote.

## Native stake accounts

Set `native_stake = true` in `[chains.solana]` (the default). Discovery filters the native Stake program by each wallet's **withdrawal authority**, so delegated staking authority held by a service does not change ownership attribution. Initialized and delegated accounts are supported, including accounts activating, deactivating, or locked by a custodian. The final snapshot rechecks the withdrawal authority and uses the full account lamport balance, including credited epoch rewards, undelegated SOL, and refundable rent. Uncredited future rewards are not projected. Details show delegation information and lockup status; the USD valuation does not imply the entire balance can be withdrawn immediately. A closed or transferred account stops contributing at the next coherent refresh. The read uses the same final bank and Clock sysvar as the other on-chain positions.

## Jupiter JUP staking

Set `jup_staking = true` in `[chains.solana]` (the default) to track [Jupiter DAO governance staking](https://vote.jup.ag/). Escrow and token-vault addresses are derived locally for each configured wallet and added to the shared account batches; this adds no program scans. Escrow, locker, vault, JUP mint, and Clock are re-read in the same final slot as wallet balances. Principal uses fresh Jupiter JUP prices under the existing verification and quote-age rules.

Positions include recorded staked principal, full unstaking balances, and pending partial withdrawals, counted once. The reader validates the canonical program, locker, escrow owner, mint, vault authority, and vault backing. Voting delegation does not transfer ownership, vote multipliers do not increase token quantities, and unsolicited vault transfers do not increase recorded principal. Details identify full-lock/cooldown status and show pending partial withdrawals separately. Individual partial-withdrawal unlock dates and unclaimed ASR rewards are outside coverage; rewards already credited to recorded stake are included. Wallet-held JUP remains a separate balance.

Account layouts follow Jupiter's deployed [locked-voter program](https://github.com/TeamRaccoons/WAGMI/tree/main/programs/locked-voter), checked against the governance frontend's deployment addresses.

## On-chain lending: JupLend, Project0, and Save

All three integrations are enabled by default and follow the configured Solana slot schedule:

```toml
[chains.solana.lending]
juplend = true
project0 = true
save = true
```

JupLend Earn fTokens are replaced with their underlying balance using the market exchange price, projected liquidity interest, and active embedded Earn rewards. Borrow discovery batches reads of NFT Metaplex metadata, checks its mint and vault-admin update authority, then probes only matching candidates. Metadata names and symbols are not trusted; the actual program-owned Position account and its PDAs/mint are verified before counting a claim. This avoids one program scan per unrelated NFT. Borrow receipt NFTs identify classic T1 vault positions: collateral and debt include current exchange prices, vault rate magnifiers, dust deductions, and partial/full liquidations, including historical ticks and merged branches. Both Borrow balances use the protocol’s normalized nine-decimal precision, independently of the underlying mint decimals; exchange prices use twelve-decimal precision. Earn receipt balances retain native mint units. The final snapshot's Clock sysvar supplies accrual time. Smart collateral/debt vault types are discovered but remain explicitly unpriced until their share conversions are implemented.

Project0 accounts include every active bank balance, with I80F48 share indices, native bank interest, applicable bank/insurance/group fees, circuit-breaker interest freezes, and active borrowing premiums. Each side with fewer than one share is treated as empty, matching the program's `Balance::is_empty` rule before index conversion or native-unit rounding. Native, staked, and SOL banks are supported. Integrated Kamino, Drift, Solend, and JupLend deposit banks convert their venue balances to the underlying mint rather than treating receipt units as underlying units. JupLend banks use the same Earn projection as directly held fTokens. Kamino/Drift/Solend conversions use their published reserve indices read at S; pending venue interest/rewards after the recorded checkpoint are excluded and an older checkpoint produces a partial-coverage notice. Separate Project0 emission rewards are excluded with a notice when configured. Unknown future venue tags leave the entire margin account unpriced.

Save (formerly Solend) scans owner-filtered obligations and recognizes wallet-held cTokens from the mainnet reserve catalog. Unpledged cTokens and collateral escrowed in obligations are separate holdings; recognized receipts are removed from wallet valuation. Every active deposit and borrow reserve is re-read at S. The reader projects each reserve's three-segment borrow curve with Save's slot compounding (63,072,000 slots/year), takes the protocol share of new interest, converts collateral using the projected exchange rate, and updates obligation debt from its cumulative borrow index. Native token units round assets down and final debt up; cached obligation USD values and reserve oracle prices are not used. Mainnet Save reserves/obligations are supported; external farms holding cTokens are outside this reader.

Protocol rows show collateral, debt, net equity, and reference-price LTV. Select a row and use `PgUp`/`PgDn` to inspect all component quantities, mint addresses, price slots, and snapshot provenance. These LTVs use Jupiter prices; they are not protocol risk-weighted health or protocol oracle liquidation calculations. JupLend's configured liquidation threshold is shown for classic vaults. Receipt tokens are removed from wallet totals to avoid double counting. Borrow receipts, Save obligations, and bank liabilities cannot be excluded by wallet mint filters: liability prices are requested even when absent from the verified registry, and a missing debt quote makes the whole position unpriced. Unknown conversions never become a zero liability. Positive underlying assets still follow the verification/allow policy.

The account layouts and arithmetic are based on the primary [JupLend IDLs](https://github.com/jup-ag/jupiter-lend/tree/main/target/idl), [Fluid Solana programs](https://github.com/Instadapp/fluid-solana-programs), [Project0 program](https://github.com/0dotxyz/marginfi-v2), and [Project0 SDK](https://github.com/0dotxyz/p0-ts-sdk), and [Save mainnet program](https://github.com/solendprotocol/solana-program-library/tree/mainnet/token-lending).

## Kamino Liquidity vaults

`kamino = true` in `[chains.solana.liquidity]` enables the on-chain managed LP vault reader. It supports Orca Whirlpools, Raydium CLMM, and Meteora DLMM strategies, independently of the switches for directly owned LP positions. Only strategies matching actual held share mints or wallet-owned farm users are followed. Each wallet/strategy gets one position combining wallet shares and shares in ordinary Kamino Farms, including active stake, pending deposits, and pending withdrawals. Strategy, farm user/state, share mint, recorded idle balances, DEX position, pool, tick/bin dependencies, and fee configuration all come from the same final bank.

Valuation uses the strategy's recorded token inventory plus current DEX principal and pending trading fees, distributed by the strategy's recorded `sharesIssued`. Pending trading fees deduct the greater of strategy and global minimum performance fee before attribution. Vault donations are not treated as recorded inventory; an idle vault with insufficient backing rejects the refresh. The reader validates that the strategy owns its position NFT (or DLMM position), and wallet share receipts are removed from raw totals. Separate farm emissions, strategy reward tokens, and DEX emission rewards are excluded with notices. Farm users with zero active, pending-deposit and pending-withdrawal principal add no claim or farm dependencies. Current delegated or non-unit/slashed farm share conversions remain explicit unknown/unpriced vault claims after custody, ownership and dependency validation; other validated positions can publish. This is a reference valuation before withdrawal charges and transfer taxes.

Layouts follow the primary [Kamino Liquidity SDK](https://github.com/Kamino-Finance/kliquidity-sdk) and [Kamino Farms SDK](https://github.com/Kamino-Finance/farms-sdk).

## Liquidity positions

LP discovery is enabled by default. These adapters use the same final account snapshot as wallet balances, and refresh on the configured Solana slot schedule:

| Protocol | Direct ownership model | Included valuation |
| --- | --- | --- |
| Pump.fun / PumpSwap | Fungible LP receipts | Share of actual pool vault reserves, excluding protocol/creator fees retained in the quote vault |
| Orca Whirlpools | Position NFTs and bundled positions, mutable and immutable deployments | Concentrated liquidity principal plus current claimable trading fees; fixed and dynamic tick arrays |
| Meteora DLMM | Wallet-owned PositionV2 accounts, including extended positions | Per-bin reserve shares plus current claimable trading fees |
| Meteora DAMM v2 | Position NFTs, including compounding pools | Unlocked and vested principal plus current claimable trading fees, including fee rights on permanently locked liquidity |
| Raydium CPMM | Fungible LP receipts | Share of pool reserves after protocol, fund, and creator fee deductions |
| Raydium CLMM | Position NFTs | Concentrated liquidity principal plus current claimable trading fees |
| Raydium AMM v4 | Fungible LP receipts | Pool vaults plus OpenBook/Serum open-orders balances, minus pending PnL deductions |

Fungible LP calculations use the pool's recorded LP supply, not the mint's reduced supply after direct burns. PumpSwap virtual boost reserves are not counted as wallet-owned tokens. Position NFTs and fungible receipts are removed from the wallet subtotal once recognized, preventing receipt/underlying double counting. LP quantities are calculated in integer raw units with rounding down; each principal/fee leg is priced by its exact underlying mint through Jupiter. The same verification/allow policy applies to those underlying mints. If any nonzero leg has no accepted fresh quote, the entire position is unpriced and coverage is marked partial. Pool ratios are never used to invent a USD price for an unknown mint.

LP rows appear in the protocol table with zero debt. Select a row to inspect its pool, source accounts, principal/fee amounts, USD values, and snapshot slot. JSON exposes these legs under `components`, including each mint, role (`principal` or `fees`), exact quantity, price, price slot, and USD value. History keeps LP net equity as a protocol-position segment, with the same stable-color and Others grouping rules as other series.

Farming/emission rewards, third-party farm and locker custody (apart from ordinary Kamino Farms holding recognized Kamino Liquidity shares), Meteora DAMM v1 vault pools, Raydium locked-LP farm receipts, and ordinary Pump.fun bonding-curve/creator-fee claims are not included. Configured farming rewards on a supported pool produce an explicit coverage notice. DAMM permanently locked principal is excluded because it cannot be redeemed; its claimable trading fees remain included. A DLMM position with a separate fee owner excludes fees that belong to that other owner and reports the limitation. Token-2022 values use nominal units before any withdrawal transfer tax or scaled-UI adjustment; these are reference valuations, not guaranteed redemption proceeds.

```toml
[chains.solana.liquidity]
enabled = true
pumpswap = true
orca = true
meteora = true
raydium = true
kamino = true
```

Set `enabled = false` to disable LP tracking, or disable an individual family. The lending switches are independent. Program-scan failures, invalid account layouts, missing final dependencies, and incomplete account batches retain the last complete chain snapshot and expose the error; they never silently imply a zero protocol balance.

Layouts and calculations follow the published [PumpSwap IDL](https://github.com/pump-fun/pump-public-docs/blob/main/idl/pump_amm.json) and [retained-fee accounting](https://github.com/pump-fun/pump-public-docs/blob/main/docs/VIRTUAL_QUOTE_RESERVES_FEE_ADJUSTMENT.md), [Orca SDK](https://github.com/orca-so/whirlpools/tree/main/rust-sdk), [Meteora DLMM SDK](https://github.com/MeteoraAg/dlmm-sdk), [Meteora DAMM v2 program](https://github.com/MeteoraAg/damm-v2), [Raydium CPMM](https://github.com/raydium-io/raydium-cp-swap), [Raydium CLMM](https://github.com/raydium-io/raydium-clmm), and [Raydium AMM v4](https://github.com/raydium-io/raydium-amm). Raydium tick factors in `src/chains/solana/protocols/lp/math.rs` follow its Apache-2.0 program implementation. Core Orca integer tick calculations use the official `orca_whirlpools_core` crate.

Configured per-wallet Uniswap v4 NFT identities are optional discovery hints on every supported EVM chain. Current `ownerOf` at the pinned block filters stale hints; an exact match to the current unique NFT count proves the inventory before ordinary pool/fee reads. No configured amount is accepted. Incomplete inventories use the existing API/unknown path. Identity caches and transfer reconciliation retain their existing lifetime.
