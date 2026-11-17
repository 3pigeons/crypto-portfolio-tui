# Solana live benchmarks

[Developer guides](README.md) · [Local live benchmarks](public-benchmarks.md) · [Network flow](network/solana.md)

The dedicated runner measures live collection for a locally supplied wallet. It records account chunks, observations and RPC counters. Keep profiles and reports under the ignored `benchmarks/` directory.

```sh
cargo build --release --locked --example solana_benchmark
python3 scripts/benchmark_solana.py --validate-only
python3 scripts/benchmark_solana.py --output benchmarks/solana/verification.json
```

The runner defaults to `benchmarks/solana/manifest.json`. Pass `--manifest PATH` for a corpus stored elsewhere. Each profile references a TOML file with exactly one Solana wallet. An optional `SOLANA_RPC_URL` environment variable selects the RPC endpoint.

The manifest uses `schema_version: 1`, `required_families` and a list of `profiles`. Each profile specifies `file`, `families` and an `expected_sources` mapping from source name to minimum nonzero positions. Optional `expected_mints` and `expected_accounts` check provenance. Use `expected_claims` for a current claim whose quantity can remain unknown. Profiles marked `stress` run only with `--include-stress`. Use `--case` to select a profile.

A profile exercises the same wallet inventory, ownership and dependency checks as ordinary collection. Large inputs span batches of at most 100 accounts. Multi-slot sources report their observation range and leave the shared state cursor unset. Indexed Kamino data retains independent freshness.

Named RPC counters measure HTTP attempts, including retries. `snapshot_accounts`, `snapshot_chunks` and `snapshot_rounds` count inventory and read rounds. Compare request shape and repeat timings with the same provider.
