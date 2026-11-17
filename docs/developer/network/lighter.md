# Lighter Core network calls

[Network overview](README.md) · Current request flow, 2026-11-12.

## Endpoints

`chains.lighter.api_url` selects the API origin; the public default is `https://mainnet.zklighter.elliot.ai`. No API key, private key, authentication token, signer or Ethereum RPC is used.

| Service | HTTP method | URL | Calls |
| --- | --- | --- | --- |
| Account inventory and quantities | `GET` | `https://mainnet.zklighter.elliot.ai/api/v1/account?by=l1_address&value={wallet}&active_only=true` | All main/subaccount identities, spot quantities, reported trading equity, active perpetuals, held pool shares and coverage fields. Continuation adds `cursor={next_cursor}`. |
| Spot identities and prices | `GET` | `https://mainnet.zklighter.elliot.ai/api/v1/assetDetails` | One shared directory/index-price response per refresh, across all wallets. |
| Held pool NAV and staking backing | `GET` | `https://mainnet.zklighter.elliot.ai/api/v1/account?by=index&value={pool_index}&active_only=true` | One response per distinct nonzero held pool, deduplicated across wallets/subaccounts. Reads current pool equity, LIT backing for staking pools and total share supply. |

Only these read endpoints are used. There is no global pool scan, order-book download, per-market pricing request, account-transaction request or activity polling.

## First startup: actual order

```text
Lighter worker starts
    |
    +---- Bootstrap: no session network work
    |
    +---- Read local UTC seconds -> due refresh
                                  |
                 +----------------+---------------------+
                 |                                      |
                 v                                      v
       GET assetDetails                       Wallet jobs (up to max_in_flight)
       shared prices/identities                         |
                 |                              GET account by=l1_address
                 |                                      |
                 |                              Follow next_cursor pages
                 |                              sequentially for this wallet
                 |                                      |
                 |                              WAIT for all wallet pages
                 |                                      |
                 |                              Deduplicate nonzero held pool IDs
                 |                                      |
                 |                              GET account by=index per held pool
                 |                              up to max_in_flight concurrently
                 |                                      |
                 +----------------+---------------------+
                                  |
                         WAIT for prices + wallets + held pools
                                  |
                         Validate identities/counts/quantities
                         Normalize Spot, Perpetuals, Public pools, Staking
                                  |
                         Publish one complete Lighter update
```

Every request shares one semaphore, default four in flight. The price request overlaps account reads; wallet jobs overlap one another. Pages within a wallet depend on the preceding cursor. Pool requests begin after wallet pages complete; they do not wait for prices. No JSON-array HTTP batch is used.

## Recurring refreshes and cadence

- `head()` returns local Unix seconds without a network request. This cursor schedules reads; it is not a Lighter block number.
- `refresh_every_seconds` defaults to 30; `poll_interval_ms` defaults to 1,000. A manual refresh collects again immediately through the existing scheduler.
- Every refresh repeats account pages, shared asset prices and only the currently held pools. Identities and balances are not session-cached; newly created subaccounts and newly acquired pool shares are rediscovered.
- Sources use `state_cursor = None`. UI status shows `timer UTC` and `API state`. Shared collection timing leaves initial collection unbounded and learns later work allowances from accepted durations. There is no separate financial acquisition timer. Sources retain the actual first successful receipt time and describe the full receipt-to-completion interval. Requests use the common transport timeout/retry policy. A completed update is published atomically across all configured Lighter wallets.
- API reads return independently observed latest state; they do not accept a historical portfolio block. `transaction_time` is the account's last transaction time in microseconds, not a response-freshness timestamp.
- HTTP transport/status retries use the shared HTTP client, up to three attempts. Failed HTTP/API responses, malformed data, unfinished pagination or an expired response window retain the preceding complete Lighter snapshot.

## Account and valuation rules

- Wallets are Ethereum-format L1 addresses. Account pages must report the requested owner and consistent index/account_index fields. Account types 0/1 supply main/subaccount holdings. Pool/insurance/staking accounts (types 2/3/4) discovered under an operator address do not contribute their entire AUM.
- Spot uses `assets[].balance`, including any `locked_balance` reserved for spot orders. Reserved balances are not added a second time. `margin_balance` is separate from spot. Spot rows use identities `lighter:{asset_id}`, with exchange-listed trust and fresh asset index prices; missing quotes stay unpriced, unknown identities stay unverified. Token-ignore filters accept these IDs.
- Trading accounts contribute reported `total_asset_value` once, using USDC as the USD reference. Account details include Classic/Unified mode and cross/isolated perpetual size, side, entry, notional, unrealized PnL, liquidation price and allocated margin. Collateral, free/available balance, position notional, allocated margin, realized PnL and funding history are not additional portfolio assets.
- Negative trading equity is a negative net contribution. It is not replaced by zero or by the size of short-position notional.
- Owned pool shares contribute gross `pool.total_asset_value × shares_amount / pool_info.total_shares`. Only held shares count; pool AUM, deposit principal, strategies and pool PnL are not added again. Redemption/performance fees are not deducted; the reported operator fee is shown in details. There is no recursive pool expansion.
- Type 4 staking pool shares contribute `pool.assets[LIT].balance × owned shares / pool_info.total_shares` LIT. LIT is canonical asset 2, priced with the shared directory's LIT index price. These shares appear only under Staking, separately from public-pool USDC NAV. Current backing includes any credited rewards; deposit principal and historical rewards are not added. Missing quotes leave quantities visible and unpriced. Other nonzero assets, margin, trading equity, open perpetuals or nested claims leave the staking claim unpriced pending a supported conversion. Pool asset identities must be unique, balances nonnegative and owned shares no greater than a positive supply.
- Pending unlocks for asset 2 contribute their LIT amount separately from remaining pool shares, spot and trading equity, matching the official client's account-equity accounting. Each request retains its unlock timestamp (Unix milliseconds); passing that time does not remove a claim until the API removes it. No hypothetical future rewards are included. `tokens.ignore` accepts `lighter:2` for spot, supported staked and pending LIT; unresolved pool claims remain visible because they can contain liabilities.
- Non-USDC margin and binary-option positions leave the affected trading-account equity unpriced pending reconciliation. Non-LIT pending unlocks have an explicit unpriced coverage row; no additional balance is assumed. Spot and separately valued pool/staking shares remain visible. Malformed or negative pending amounts reject the batch.
- Complete empty account lists clear preceding holdings. A failed lookup, including an API rejection for an unregistered address, does not become an assumed zero balance.

## Bounds and validation

- At most 32 account-directory pages per wallet; at most `max_accounts_per_wallet` accounts (default 100, configurable to 1,000). Reported totals must remain stable and match the completed directory. Repeated cursors and duplicate accounts are rejected.
- At most 256 distinct held pools per refresh. Pool responses must contain exactly the requested pool account and a positive total share supply. Owned shares cannot exceed supply.
- Account arrays are bounded. Duplicate assets/markets/share claims, inconsistent listed symbols, invalid directions/margin modes, impossible reserved balances and arithmetic overflow reject the update.
- No source claims a common RPC slot or block. Saved snapshots retain the API freshness description and null state cursor through the existing snapshot storage.

## Flow implementation map

Dependency execution and endpoint admission use [shared scheduling](../scheduling.md). The tasks below declare chain-specific work and state validation.

| Stage | Implementation | Dependencies |
| --- | --- | --- |
| Settings and defaults | [config/lighter.rs](../../../src/config/lighter.rs) | API origin, wallet addresses, time cadence and request bounds. |
| Adapter and local cadence | [mod.rs](../../../src/chains/lighter/mod.rs), [worker.rs](../../../src/tracker/worker.rs) | Existing independent chain worker; no separate UI timer. |
| REST and pagination | [api.rs](../../../src/chains/lighter/api.rs) | Shared semaphore, typed response fields, owner/identity/cursor checks. |
| Recurring collection | [refresh.rs](../../../src/chains/lighter/refresh.rs) | Independent prices and account/pool branches, held-pool deduplication and one atomic publication. |
| Accounting | [positions.rs](../../../src/chains/lighter/positions.rs), [staking.rs](../../../src/chains/lighter/staking.rs) | Separate spot balances, trading equity, gross pool shares, LIT staking/unstaking and unresolved claims. |
| Fixture coverage | [tests/lighter.rs](../../../tests/lighter.rs), [staking fixtures](../../../tests/lighter/staking.rs) | Accounting, pagination, staking conversion, pending unstakes, failure retention, request overlap, history and UI labels. |

## API references

- [Official account API and pagination parameters](https://github.com/elliottech/lighter-python/blob/main/docs/AccountApi.md)
- [Detailed account fields](https://github.com/elliottech/lighter-python/blob/main/docs/DetailedAccount.md), [asset balances](https://github.com/elliottech/lighter-python/blob/main/docs/AccountAsset.md) and [asset prices](https://github.com/elliottech/lighter-python/blob/main/docs/Asset.md)
- [Perpetual positions](https://github.com/elliottech/lighter-python/blob/main/docs/AccountPosition.md), [owned pool shares](https://github.com/elliottech/lighter-python/blob/main/docs/PublicPoolShare.md) and [pool supply](https://github.com/elliottech/lighter-python/blob/main/docs/PublicPoolInfo.md)
- [Official account-read schemas](https://github.com/elliottech/lighter-agent-kit/blob/main/references/schemas-read.md)
- [Official client staking account type](https://github.com/elliottech/lighter-ts/blob/main/src/store/types.ts), [LIT identity](https://github.com/elliottech/lighter-ts/blob/main/src/store/orderbook/selectors.ts), [share and pending-unstake accounting](https://github.com/elliottech/lighter-ts/blob/main/src/hooks/usePublicAccountsEquity.ts) and [unlock timestamp handling](https://github.com/elliottech/lighter-ts/blob/main/src/hooks/useAccountsQuery.ts)
