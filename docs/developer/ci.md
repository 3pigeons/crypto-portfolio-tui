# CI and releases

[Developer guides](README.md) · [Contributing](../../CONTRIBUTING.md)

## Checks

[CI](../../.github/workflows/ci.yml) runs for pull requests, pushes to `main` or `master`, merge queues and manual dispatches. The release workflow calls the same checks on the tagged commit. Tests use fixtures and local mock servers; no provider credentials or wallet configuration are required.

| Job | Checks |
| --- | --- |
| Formatting, Clippy and docs | Rustfmt, Clippy with warnings denied, rustdoc with warnings denied, and Actionlint for workflow syntax |
| Tests | All unit/integration targets and doctests on Linux and macOS |
| Compatibility | All targets compile on the declared minimum Rust 1.94.0 and the latest stable Rust |
| Coverage | Instrumented tests, a 90% source line coverage floor, and HTML/LCOV reports |
| Release build and package | Optimized build, offline CLI smoke tests, synthetic coverage fixture checks and config validation, source package contents and compilation of the packaged source |
| Dependencies | Gitleaks secret scanning across Git history; RustSec advisories, licenses, dependency requirements and allowed sources through Cargo Deny; third-party notice generation through Cargo About |
| CI result | Requires every job above to succeed; use this single check for branch protection |

[rust-toolchain.toml](../../rust-toolchain.toml) pins the compiler, formatter and Clippy used for development, tests, coverage and release builds. Compatibility checks override that toolchain explicitly. When raising the minimum Rust version in `Cargo.toml`, also change the minimum-version entry in the CI matrix.

Jobs have timeouts and read-only repository permissions. Actions are pinned to full commit hashes. Actionlint 1.7.12 uses its upstream Linux x86-64 release archive with a pinned SHA-256 checksum; the Rust tool installer is used for Cargo tools. Checkout does not retain credentials, and fork PRs run with no repository secrets. Superseded PR/branch runs are cancelled; tag runs finish independently. Cargo caches are separated by job, OS and compiler.

CI uses `line-tables-only` debug information for dev/test builds, retaining file/line backtraces without full DWARF in every integration binary. Coverage compiles at most two Cargo jobs at once and uses a separate compact-build cache prefix. Disk availability and instrumented target size are reported even on test failures. Instrumentation, test targets and the 90% line floor are unchanged.

## Local commands

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-targets --all-features --locked
cargo test --workspace --doc --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked
cargo build --release --locked
cargo package --list --allow-dirty --locked > target/package-files.txt
python3 scripts/check_package.py target/package-files.txt
cargo package --allow-dirty --locked
```

Install the additional tools used by CI when working on those checks. Building Cargo Deny from source requires Rust 1.95 or newer. CI installs its prebuilt binary and keeps the project's toolchain pinned.

```sh
cargo +stable install --locked cargo-deny --version 0.22.3
cargo install --locked cargo-about --version 0.9.3 --features cli
cargo install --locked cargo-llvm-cov --version 0.9.4
rustup component add llvm-tools-preview
cargo deny --workspace --all-features --locked check
cargo about generate --workspace --locked --fail scripts/licenses.hbs --output-file target/THIRD_PARTY_LICENSES.txt
cargo llvm-cov clean --workspace --locked
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only \
  cargo llvm-cov --workspace --all-targets --all-features --locked --no-report
mkdir -p target/coverage
cargo llvm-cov report --lcov --output-path target/coverage/lcov.info
cargo llvm-cov report --html --output-dir target/coverage
cargo llvm-cov report --fail-under-lines 90
```

Install [Actionlint](https://github.com/rhysd/actionlint/blob/main/docs/install.md) 1.7.12 and ShellCheck, then run `actionlint` after editing workflows. Actionlint skips shell analysis when ShellCheck is absent, so keep both available to match CI. Python scripts require Python 3.11 or newer.

## Coverage reports

The coverage job cleans workspace coverage artifacts after restoring the cache. It runs the full test suite once, then produces all formats from the same profiles. Source files, including the application entry points, are measured; dependencies and integration-test source files are excluded by Cargo LLVM Cov's defaults. The 90% floor applies to aggregate line coverage, not branch coverage. Doctests run separately without coverage instrumentation.

Download the `coverage` artifact from the Actions run. `html/index.html` contains file-level reports; `lcov.info` can be imported into coverage tools, and `summary.txt` contains the console report. Reports are retained for 14 days, with the aggregate result also shown in the job summary. No external coverage account or token is needed. Raise the floor as test coverage improves rather than excluding difficult application modules.

## Dependencies

[Dependencies](../../.github/workflows/dependencies.yml) also runs daily at 06:23 UTC and supports manual dispatch, so newly reported advisories are detected without a code change. Review and update the Cargo lockfile and GitHub Actions pins in a maintainer PR before releases or when an advisory requires an update. Use `cargo update --locked --dry-run` to preview compatible crate updates. Enable Dependabot alerts in the repository settings for GitHub notifications.

The same workflow runs Gitleaks 8.30.1 against all fetched branches and tags, with a full-history checkout and redacted output. Its upstream Linux archive is pinned by SHA-256. A finding fails the workflow and therefore the required `CI result` check. The scanner needs no repository secrets. To run the same scan locally after installing that version:

```sh
gitleaks git --log-opts="--all --full-history" --redact=100 --no-banner
```

Git scanning does not inspect GitHub issue/PR comments, Actions logs or artifacts; review those separately before making a private repository public.

[deny.toml](../../deny.toml) rejects vulnerable, unsound, yanked, unmaintained and unapproved-license dependencies, plus unknown registries or Git sources. Multiple upstream dependency versions may coexist. The sole advisory exception is the archived `paste` build-time macro required transitively by Alloy; it is a maintenance notice, not a vulnerability exemption. Review that exception when upgrading Alloy.

Application UTC timestamps use Jiff, replacing Chrono after `RUSTSEC-2026-0543`. Saved snapshots and activity data retain their RFC 3339 string format and nanosecond precision; the migration does not require rewriting saved files or adding an advisory exception.

Orca math stays on Apache-2.0 `orca_whirlpools_core` 1.0.3 and its locked macros 1.0.3. Later releases use the noncommercial Orca License. After a lockfile refresh, run `cargo update -p orca_whirlpools_macros --precise 1.0.3` if Cargo upgraded the transitive macro crate. The license check rejects incompatible versions.

The source-package check requires the license, README, contributor instructions, lockfile and public config template. It rejects default private config, cached activity, snapshots, recordings and build output. Release archives use an explicit public-file list. Cargo About uses [about.toml](../../about.toml) and the [notice template](../../scripts/licenses.hbs) to bundle dependency license text and attribution; keep its accepted licenses aligned with `deny.toml`.

## Releases

[Release](../../.github/workflows/release.yml) runs only when a `v*` tag is pushed. The tag must equal `v` plus the version in `Cargo.toml`. It runs the complete CI workflow before building binaries for:

| Archive target | Runner |
| --- | --- |
| Linux x86-64, GNU libc | Ubuntu 24.04 |
| macOS Apple Silicon | macOS 15 |

Linux and macOS are the supported platforms. Each binary is smoke-tested with offline preview and config validation. The `.tar.gz` archives contain the executable, README, MIT license, example configuration and generated `THIRD_PARTY_LICENSES.txt`. The final job gathers all archives and writes `SHA256SUMS`, then creates a **draft** GitHub release with generated notes. This job alone has `contents: write`; it requires no custom secret. A rerun can update a draft's assets but refuses to change a published release. There is no automatic crates.io publication.

Release procedure:

1. Update `Cargo.toml` and `Cargo.lock` to the intended version and merge after CI succeeds.
2. Create and push the matching tag, for example `git tag v0.1.0` followed by `git push origin v0.1.0`.
3. Review the draft's artifacts, checksums and release notes, then publish the draft in GitHub.

## GitHub repository setup

After the first push, enable Actions and Dependabot alerts. In a branch ruleset, require pull requests and the `CI result` status check before merging, including administrators if desired. Enable the merge queue if using it; its event is already supported. These repository settings are configured on GitHub, not by committing workflow files. The default branch should be `main` or `master`; update the push filter if using another name.
