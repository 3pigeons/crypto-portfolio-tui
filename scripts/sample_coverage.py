#!/usr/bin/env python3
"""Build a local benchmark config and check a config's protocol coverage."""
import argparse
from copy import deepcopy
from datetime import datetime, timezone
import json
import re
from pathlib import Path
import subprocess
import tempfile
import tomllib

from benchmark_chains import matches, nonzero

ROOT = Path(__file__).resolve().parent.parent
EVM = {"ethereum", "base", "arbitrum", "avalanche", "bsc", "monad", "robinhood"}


def identity(chain, address):
    return address.lower() if chain in EVM | {"hyperliquid", "lighter"} else address


def merge(target, incoming):
    for key, value in incoming.items():
        if key not in target:
            target[key] = deepcopy(value)
        elif isinstance(value, dict) and isinstance(target[key], dict):
            merge(target[key], value)
        elif isinstance(value, list) and isinstance(target[key], list):
            for item in value:
                if item not in target[key]:
                    target[key].append(deepcopy(item))
        elif target[key] != value:
            raise ValueError(f"Conflicting benchmark setting: {key}")


def literal(value):
    if isinstance(value, bool):
        return str(value).lower()
    if isinstance(value, (int, float)):
        return str(value)
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, list):
        return "[" + ", ".join(literal(item) for item in value) + "]"
    raise ValueError("Unsupported sample setting type")


def dumps(config):
    lines = []
    for wallet in config["wallets"]:
        lines.append("[[wallets]]")
        lines.extend(f"{key} = {literal(value)}" for key, value in wallet.items())
        lines.append("")

    def table(path, values):
        scalars = {key: value for key, value in values.items() if not isinstance(value, dict)}
        if scalars:
            lines.append("[" + ".".join(json.dumps(key) for key in path) + "]")
            lines.extend(f"{json.dumps(key)} = {literal(value)}" for key, value in scalars.items())
            lines.append("")
        for key, value in values.items():
            if isinstance(value, dict):
                table(path + [key], value)
    for key, value in config.items():
        if key != "wallets":
            table([key], value)
    return "\n".join(lines)


def corpus(directory):
    combined = {"wallets": [], "chains": {}}
    cases = []
    gaps = []
    assigned = set()
    manifests = sorted(directory.glob("*/manifest.json"))
    if not manifests:
        raise ValueError(f"No benchmark manifests found in {directory}")
    for manifest_path in manifests:
        chain = manifest_path.parent.name
        manifest = json.loads(manifest_path.read_text())
        gaps.extend({"chain": chain, **gap} for gap in manifest.get("gaps", []))
        for profile in manifest["profiles"]:
            if profile.get("stress"):
                continue
            config = tomllib.loads((manifest_path.parent / profile["file"]).read_text())
            wallet = config.pop("wallets")[0]
            key = (chain, identity(chain, wallet["address"]))
            if key not in assigned:
                assigned.add(key)
                combined["wallets"].append(wallet)
            merge(combined, config)
            if chain == "solana":
                requirements = [{"source": source, "minimum": count}
                                for source, count in profile.get("expected_sources", {}).items()]
                families = profile["families"]
            else:
                # These cases deliberately test missing discovery. The runnable
                # all-protocol sample instead includes the separately checked LP.
                requirements = [r for r in profile["requirements"]
                                if not r.get("expect_unpriced_claim")]
                families = [r["family"] for r in requirements]
            expected_claims = profile.get("expected_claims", {})
            if requirements or expected_claims:
                cases.append({"chain": chain, "file": profile["file"],
                              "owner": wallet["address"], "families": families,
                              "requirements": requirements,
                              "expected_claims": expected_claims,
                              "expected_mints": profile.get("expected_mints", []),
                              "expected_accounts": profile.get("expected_accounts", [])})
    # Make both integrated GMX receipt types visible in the runnable sample.
    configured_chains = {chain for chain, _ in assigned}
    for chain in ["arbitrum", "avalanche"]:
        if chain in configured_chains:
            combined["chains"].setdefault(chain, {}).setdefault("protocols", {})["gmx"] = True
    return combined, cases, gaps


def assignment_checks(config, cases):
    assigned = {(chain, identity(chain, wallet["address"]))
                for wallet in config["wallets"] for chain in wallet["chains"]}
    return [{"chain": case["chain"], "file": case["file"], "families": case["families"],
             "assigned": (case["chain"], identity(case["chain"], case["owner"])) in assigned}
            for case in cases]


def assess(data, case):
    sources = [source for source in data["sources"].values()
               if source["chain"] == case["chain"]
               and identity(case["chain"], source["wallet"]) == identity(case["chain"], case["owner"])]
    checks = []
    for requirement in case["requirements"]:
        count = sum(matches(position, requirement)
                    for source in sources if source["source"] == requirement["source"]
                    for position in source["positions"])
        checks.append(count >= requirement.get("minimum", 1))
    for name, minimum in case.get("expected_claims", {}).items():
        count = sum(not position.get("ignored") for source in sources
                    if source["source"] == name for position in source["positions"])
        checks.append(count >= minimum)
    # A wallet's unrelated SOL/USDC balance cannot stand in for a NAV receipt.
    held_mints = {p.get("mint") for source in sources for p in source["positions"]
                  if not p.get("ignored") and nonzero(p)}
    checks.extend(mint in held_mints for mint in case["expected_mints"])
    accounts = {account for source in sources for p in source["positions"]
                for account in p.get("accounts", [])}
    checks.extend(account in accounts for account in case["expected_accounts"])
    return all(checks) and bool(sources)


def redact(message):
    message = re.sub(r"https?://\S+", "<endpoint>", message)
    message = re.sub(r"0x[0-9a-fA-F]{40,64}", "<address>", message)
    message = re.sub(r"ta[A-Za-z0-9_-]{40,60}", "<account>", message)
    return re.sub(r"(?<![A-Za-z0-9])[1-9A-HJ-NP-Za-km-z]{32,50}(?![A-Za-z0-9])", "<account>", message)


def failure_kind(message):
    text = message.lower()
    if "429" in text or "rate limit" in text:
        return "rate_limited"
    if "timeout" in text or "timed out" in text:
        return "timeout"
    if "limit" in text or "exceed" in text:
        return "limit_exceeded"
    return "collection_failed"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, default=Path("portfolio.toml"))
    parser.add_argument("--corpus", type=Path, default=ROOT / "benchmarks",
                        help="Directory containing private per-chain benchmark manifests")
    parser.add_argument("--build", type=Path, help="Write a local config from the benchmark corpus")
    parser.add_argument("--live", action="store_true", help="Collect the actual config one chain at a time")
    parser.add_argument("--chain", action="append")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/crypto-portfolio-tui")
    args = parser.parse_args()
    try:
        combined, cases, gaps = corpus(args.corpus)
    except ValueError as error:
        parser.error(str(error))
    binary = str(args.binary.resolve())
    if args.build:
        args.build.write_text("# Generated from the local benchmark corpus. Keep this config private.\n"
                              "# Holdings can change. See docs/developer/public-benchmarks.md.\n\n"
                              + dumps(combined))
        config_path = args.build
    else:
        config_path = args.config
    validation = subprocess.run([binary, "--config", str(config_path.resolve()), "--check-config"],
                                capture_output=True, text=True, check=False)
    if validation.returncode:
        raise ValueError("Application configuration validation failed; run --check-config locally for details")
    if args.build and not args.live:
        print("Built and validated the benchmark config. Use --live to check holdings.")
        return 0
    config = tomllib.loads(config_path.read_text())
    if args.chain:
        unknown = set(args.chain) - {case["chain"] for case in cases}
        if unknown:
            raise ValueError("Unknown coverage chain")
        cases = [case for case in cases if case["chain"] in args.chain]
        gaps = [gap for gap in gaps if gap["chain"] in args.chain]
    assignments = assignment_checks(config, cases)
    rows = []
    for chain in sorted({case["chain"] for case in cases}):
        selected = [case for case in cases if case["chain"] == chain]
        missing = [row for row in assignments if row["chain"] == chain and not row["assigned"]]
        row = {"chain": chain, "unassigned_cases": [r["file"] for r in missing],
               "checked_cases": len(selected), "collection_errors": [], "diagnostics": [], "cases": []}
        if args.live:
            scoped = deepcopy(config)
            scoped["wallets"] = [{**wallet, "chains": [chain]} for wallet in config["wallets"]
                                 if chain in wallet["chains"]]
            scoped["chains"] = {chain: config.get("chains", {}).get(chain, {})}
            with tempfile.TemporaryDirectory(prefix="portfolio-sample-audit-") as directory:
                path = Path(directory) / "scope.toml"
                path.write_text(dumps(scoped))
                try:
                    result = subprocess.run([binary, "--config", str(path), "--once"],
                                            capture_output=True, text=True, timeout=1200, check=False)
                    if result.returncode not in (0, 2):
                        raise ValueError("Collector failed")
                    data = json.loads(result.stdout)
                    row["collection_errors"] = sorted(set(failure_kind(x) for x in data["errors"].values()))
                    row["diagnostics"] = [redact(x) for x in data["errors"].values()]
                    for wallet in config["wallets"]:
                        row["diagnostics"] = [message.replace(wallet.get("label", ""), "<wallet>")
                                              if wallet.get("label") else message
                                              for message in row["diagnostics"]]
                    cursors = {source["state_cursor"] for source in data["sources"].values()
                               if source.get("state_cursor") is not None}
                    row["common_cursor"] = next(iter(cursors)) if len(cursors) == 1 and (
                        chain != "solana"
                        or all(source.get("state_cursor") is not None
                               for source in data["sources"].values())
                    ) else None
                    row["partial"] = data["partial"]
                    if chain != "solana" and (
                        len(cursors) > 1 or (chain in EVM | {"thru"} and not cursors)
                    ):
                        row["collection_errors"].append("invalid_common_cursor")
                    if any(source["chain"] != chain for source in data["sources"].values()):
                        row["collection_errors"].append("unexpected_chain")
                    row["cases"] = [{"file": case["file"], "families": case["families"],
                                     "passed": assess(data, case)} for case in selected]
                except (ValueError, KeyError, subprocess.TimeoutExpired):
                    row["collection_errors"] = ["collection_failed"]
        row["passed"] = not missing and not row["collection_errors"] and (
            not args.live or all(case["passed"] for case in row["cases"]))
        rows.append(row)
        print(json.dumps(row), flush=True)
    report = {"schema_version": 1, "checked_at": datetime.now(timezone.utc).isoformat(),
              "live": args.live, "scope": "current_positions" if args.live else "wallet_assignments_only",
              "configured_cases_complete": all(row["assigned"] for row in assignments),
              "passed": all(row["passed"] for row in rows) and not gaps,
              "declared_gaps": gaps, "chains": rows}
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
