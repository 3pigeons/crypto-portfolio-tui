# Chains, positions and coverage

[User guides](README.md) · [Configuration](configuration.md) · [Using the tracker](usage.md)

A chain is enabled by listing its identifier in a top-level wallet's `chains` array. Supported readers are enabled by default. A protocol name here refers to the implemented position types; it does not mean every product, reward or form of third-party custody is covered.

## Chain overview

| Identifier | Wallet assets and additional positions |
| --- | --- |
| `bitcoin` | Native BTC including unconfirmed net balance, per configured mainnet address |
| `solana` | SOL and accepted wallet tokens; native stake; Jupiter JUP staking; Kamino lending/borrowing/Multiply and liquidity vaults; JupLend; Project0; Save; PumpSwap, Orca, Meteora and Raydium LPs |
| `ethereum` | ETH and curated/configured ERC-20s; Aave; Compound III; Morpho; Spark/Sky; Maple/Syrup; Fluid; Pendle; Curve/Convex; directly owned Uniswap v3/v4 and configured v2 pairs |
| `base` | ETH and curated/configured ERC-20s; Aave; Compound III; Morpho; Uniswap v3/v4 |
| `arbitrum` | ETH and curated/configured ERC-20s; Aave; Compound III; Morpho; Uniswap v3/v4; GMX v2 GM/GLV pools |
| `avalanche` | AVAX and curated/configured ERC-20s; Aave; Uniswap v3/v4; GMX v2 GM/GLV pools |
| `bsc` | BNB and curated/configured ERC-20s; Venus; Aave; Morpho Blue and Vault V1; PancakeSwap v3 with supported farm custody; Uniswap v3/v4 |
| `monad` | MON and curated/configured ERC-20s; current native MON delegations; Aave; Neverland; Curvance; Morpho; Uniswap v3/v4 |
| `robinhood` | ETH and issuer/curated/configured ERC-20s; Morpho; Uniswap v3/v4 |
| `hyperliquid` | HyperCore spot, perpetuals, vault deposits, staking and supported account modes |
| `lighter` | Core spot/perpetual account equity, supported pool shares and LIT staking/unstaking |
| `thru` | Thru betanet wallet balances, seated spot CLOB balances/order escrow and AMM LP receipts; intentionally unpriced |

## Bitcoin balances

Native BTC is read from Esplora-compatible indexed address summaries. Confirmed funded minus spent satoshis plus signed mempool funded minus spent satoshis form the balance, using exact integer arithmetic. Pending changes appear in details and contribute to net worth; replacements and dropped transactions can change that total. This is a balance view, not a spendable-UTXO estimate.

Addresses are observed independently at their actual response times, without a shared block or mempool guarantee. API-backed sources leave `state_cursor` unset. Incomplete or invalid balance responses fail collection and retain the prior batch; missing quotes leave BTC unpriced. No transaction or UTXO enumeration is performed. Mainnet legacy, SegWit and Taproot addresses are supported. Only explicitly configured addresses count: no HD/xpub/descriptor discovery, testnets, Lightning, tokens, DeFi or recent-activity reader. [Configuration](configuration.md#bitcoin-addresses) · [Request flow](../developer/network/bitcoin.md).

## Solana positions

| Position | Included | Scope / limitations |
| --- | --- | --- |
| Wallet tokens | Native SOL and accepted token balances; recognized staking tokens can use on-chain NAV pricing | Unknown/suspicious tokens are excluded by policy; missing prices remain unpriced |
| Native stake | Stake accounts whose withdrawal authority is a configured wallet | Lockup and rent information appear in details |
| Jupiter JUP staking | Recorded principal and supported pending withdrawals | Vote multipliers do not increase token quantity; unclaimed ASR is outside coverage |
| Kamino lending | Lending, borrowing and Multiply | Indexed data has separate freshness from on-chain wallet/LP quantities |
| Kamino Liquidity | Supported Orca, Raydium and Meteora strategies; directly held and supported farm-staked shares | Separate emissions/reward tokens and unsupported share conversions are not silently valued |
| JupLend | Earn receipts/rewards and supported classic Borrow vault positions | Unsupported smart collateral/debt conversions remain unpriced |
| Project0 | Active supported bank balances, collateral and debt | Unsupported bank conversions remain unpriced; separate emission rewards are excluded |
| Save | Mainnet obligations and wallet-held cTokens | External farms holding cTokens are outside coverage |
| Direct LPs | Supported PumpSwap, Orca, Meteora and Raydium models, including supported concentrated positions and fees | Unrecognized custody or position models are outside coverage; inspect source notices |

Solana account batches may observe different slots. Large portfolios are read in chunks of at most 100 accounts; successful chunks are retained without retrying to align their slots. Balances, pool state, rates and liabilities can therefore reflect different observations, and totals are not an atomic chain snapshot. The status panel lists this under coverage rather than recurring issues. Multi-slot sources report their observed range in freshness text and leave `state_cursor` unset; incomplete responses, invalid ownership and missing dependencies still fail the refresh.

Borrowing is subtracted from assets. Recognized receipt tokens are excluded from ordinary wallet totals when their underlying position is counted. A missing liability price leaves the affected net position unpriced; it is not treated as zero debt.

Kamino farm accounts with no active, warming-up or pending-withdrawal principal do not add a farm claim. A current delegated/non-unit farm conversion outside implemented coverage stays visible as an unknown/unpriced vault claim while other validated positions can publish. Custody, ownership and dependency failures still reject the refresh.

## EVM positions

Wallet-token coverage combines curated/configured identities and available chain-specific discovery. It does not promise enumeration of every ERC-20 a wallet has ever received. Use `chains.<id>.tokens.extra` for known contracts outside the candidate set; `tokens.allow` changes acceptance and `tokens.include` changes visibility. Neither creates a price.

Aave, SparkLend, Compound, Morpho, Venus, Neverland and Curvance readers account for the supported supply/collateral and borrowing positions on their configured deployments. Morpho includes supported Blue and vault positions. Spark/Sky, Maple/Syrup, Fluid, Pendle and Curve/Convex have product-specific coverage; see notices for unsupported conversions, incentives or custody.

Ethereum Curve and Convex include LP principal and supported claimable rewards on open positions. Rewards left after a wallet fully exits a Curve gauge or Convex pool are outside coverage. Pendle continues to include supported claims after exit.

For an enabled Morpho reader, an explicit unsupported-chain API response before the first validated inventory leaves Morpho coverage unknown while other validated readers can publish a partial batch. Network/transient errors still fail collection. After an inventory has been validated, an unsupported response also fails collection so learned claims and their freshness are retained. BSC disables Morpho by default because its public API does not index chain 56. Set `morpho = true` and list wallet-specific `morpho_market_ids` for Blue markets or `morpho_vault_addresses` for Vault V1 positions to read known positions directly. Configured mode reports the rest of the Morpho inventory as unknown.

Direct Uniswap v3 positions include supported principal, fees and owed tokens. V4 discovery may require a configured NFT indexer on some chains. Per-wallet `uniswap_v4_nft_ids` can supply identity hints. Exact current count and canonical-block ownership must prove a complete inventory; stale hints do not add holdings. A held claim can remain unpriced when a complete ID set cannot be established. Custom-hook v4 positions remain unpriced even when core components are visible. Uniswap v2 requires explicitly configured canonical pair addresses; automatic pair discovery is not included. Aerodrome is not integrated on Base.

V4 inventory accepts Blockscout v2 bases and native Routescan bases ending in `/v2/network/mainnet/evm/<chain-id>`. Avalanche defaults to the keyless native base `https://api.routescan.io/v2/network/mainnet/evm/43114`; a compatible indexer can override it. These APIs supply IDs only. Current NFT count, ownership and financial state are validated through RPC; API prices and quantities are ignored.

GMX on Arbitrum and Avalanche covers v2 GM pool tokens and GLV shares. It does not cover v1 positions or perpetual trading positions. Supported pool receipts are replaced with their pool value to avoid counting both receipt and underlying exposure.

Monad native staking reads current delegations directly from the precompile: active MON, pending delegation changes and unclaimed rewards for currently enumerated validators. It does not discover pending withdrawals or rewards for fully exited validators. These omissions appear as informational coverage notes in Monad’s chain status details, without adding recurring issues. Monad coverage and saved snapshots remain partial even if the current delegation list is empty. Current balances can still produce chart bars and partial snapshots. No historical RPC scan is performed. Set `chains.monad.protocols.staking = false` to exclude this reader. Liquid staking tokens remain ordinary ERC-20 holdings; this reader does not expand their protocol custody.

## Core accounts and betanet

Hyperliquid tracks HyperCore, not HyperEVM ERC-20 wallets. Use the actual account or subaccount address, not an API agent address. Lighter uses the wallet owner rather than its API signing key. Both return current API state with explicit freshness, not an invented common RPC block.

Lighter includes LIT staking pool shares and pending LIT unstakes across main accounts and subaccounts. Staked quantities use the owned fraction of the pool's current LIT backing, including rewards reflected there; pending unstakes are separate claims. Both use the LIT index price. Missing prices or unsupported staking pool holdings remain unpriced. Unlock timestamps describe availability, not extra value; pending claims remain until the API removes them.

Thru targets betanet and all holdings stay unpriced. Live CLOB markets require current market identities after a reset. Protocol readers stay enabled and use explicit market lists or optional account discovery. They validate deployment and ownership before counting positions. See [network calls and deployment identities](../developer/network/thru.md).

The spot CLOB reader includes free base/quote balances and escrow in resting orders belonging to the wallet's trader seats. Expired orders retain their escrow until removed. The reserved seatless account and seatless order ownership are outside coverage.

AMM coverage is exact directly held LP share quantities, including configured custom-seed token accounts. Recognized receipts move out of Wallet to avoid duplicate positions. Pool reserves are shown as pool totals; wallet redemption amounts are not calculated because the deployment's locked-liquidity redemption convention has not been verified. Farm custody and external protocols are not covered. Token acceptance and ignore rules still apply. The bundled-inventory limitation appears in chain status coverage details without a recurring issue; saved observations remain partial.

## Recent activity

The live-session history page supports recent activity for Solana, Thru, HyperCore, Monad, Ethereum, Avalanche and BSC. Bitcoin, Arbitrum, Base, Robinhood and Lighter have no recent-activity reader. The list defaults to 10 records per chain/wallet and can include failed or incoming transactions. Coverage depends on the provider; it is separate from portfolio valuation. See [usage](usage.md#recent-activity).

## Missing or stale data

Press `h` to reveal hidden assets and inspect a selected row's trust, pricing and freshness details. Press `i` for chain status and grouped issues. A failed refresh retains the last committed snapshot; an unsupported or unpriced claim never becomes a fabricated zero balance.

Exact accounting rules, supported layouts and provider dependencies are documented for contributors in [integration details](../developer/integrations.md) and [network flows](../developer/network/README.md).
