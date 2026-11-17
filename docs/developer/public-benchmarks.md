# Local live benchmarks

[Developer guides](README.md) · [Solana benchmarks](solana-benchmarks.md) · [Coverage](../user/coverage.md)

The application ships an offline demo and a placeholder configuration. CI exercises config assembly with synthetic wallets and protocol checks with fixtures and local mock servers. Live profiling uses an optional local corpus under the ignored `benchmarks/` directory. Keep the corpus, generated configs and detailed live reports out of source control and release archives.

## Prepare a local profile

Create a wallet-first TOML from [portfolio.example.toml](../../portfolio.example.toml) with one wallet assigned to the chain under test. Store it beside the chain's `manifest.json`, for example in `benchmarks/bitcoin/`. List the expected current positions and any known coverage gaps. A requirement can match a source, position identity, custody account or a nonzero component such as collateral or debt.

A minimal Bitcoin manifest can use this structure:

```json
{
  "schema_version": 1,
  "chain": "bitcoin",
  "required_families": ["Native BTC"],
  "profiles": [
    {
      "file": "wallet.toml",
      "requirements": [{"family": "Native BTC", "source": "Wallet"}],
      "evidence": {"method": "Locally configured wallet with confirmed BTC"}
    }
  ]
}
```

Keep provider credentials in environment variables. For any live example you plan to share, use a project-owned or opt-in account.

## Run profiles and combined workloads

```sh
cargo build --release --locked
python3 scripts/benchmark_chains.py benchmarks/bitcoin/manifest.json --validate-only
python3 scripts/benchmark_chains.py benchmarks/bitcoin/manifest.json --output benchmarks/bitcoin/verification.json
python3 scripts/sample_coverage.py --build benchmarks/combined.toml
python3 scripts/sample_coverage.py --config benchmarks/combined.toml
python3 scripts/sample_coverage.py --config benchmarks/combined.toml --live --output benchmarks/sample-coverage.json
```

The scripts require Python 3.11 or newer. Use `--corpus PATH` with the combined runner to assemble profiles stored elsewhere. `--build` validates the generated TOML offline. The default check validates wallet assignments. `--live` invokes the ordinary `--once` collector one chain at a time and checks current positions. Use `--chain` to limit a run. Collection makes no durable snapshot or activity-cache writes.

A successful empty response cannot satisfy a nonzero position requirement. An explicit custody-only check can verify a retained unknown claim. Keep a separate quantity check or a declared quantity gap for that family. EVM and Thru benchmarks require a shared state cursor. Solana accepts independently observed account batches. API-backed Bitcoin and Core sources leave the state cursor unset.

Reports preserve partial coverage, source errors and declared gaps. Track protocol-specific checks separately, such as GM and GLV receipts on both GMX chains. Live holdings can change, so verify them again when a sample goes stale.
