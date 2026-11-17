#!/usr/bin/env python3
"""Explicit live benchmark coverage checks using the normal --once collector."""
import argparse
from datetime import datetime, timezone
from decimal import Decimal
import json
from pathlib import Path
import re
import subprocess
import sys
import time
import tomllib


def nonzero(position):
    values = [position.get(key) for key in ("amount", "assets_usd", "debt_usd", "net_usd")]
    values.extend(component.get("amount") for component in position.get("components", []))
    return any(value is not None and Decimal(str(value)) != 0 for value in values)


def matches(position, requirement):
    if position.get("ignored"):
        return False
    if requirement.get("expect_unpriced_claim"):
        # Explicitly test retained custody claims without calling them valued
        # liquidity. The manifest must also record the missing quantity coverage.
        if not position.get("valuation_error") or position.get("net_usd") is not None:
            return False
    elif not nonzero(position):
        return False
    if requirement.get("name_contains", "").lower() not in position["name"].lower():
        return False
    if requirement.get("id_contains", "").lower() not in position["id"].lower():
        return False
    if requirement.get("details_contains", "").lower() not in position.get("details", "").lower():
        return False
    if account := requirement.get("account"):
        if account.lower() not in {value.lower() for value in position.get("accounts", [])}:
            return False
    if kind := requirement.get("component_kind"):
        if not any(component["kind"] == kind and Decimal(component["amount"]) != 0
                   for component in position.get("components", [])):
            return False
    return True


def evaluate(data, requirements, chain=None):
    sources = list(data["sources"].values())
    checks = []
    for requirement in requirements:
        count = sum(matches(position, requirement)
                    for source in sources if source["source"] == requirement["source"]
                    for position in source["positions"])
        checks.append({"family": requirement["family"], "matched_positions": count,
                       "passed": count >= requirement.get("minimum", 1)})
    cursors = {source["state_cursor"] for source in sources
               if source.get("state_cursor") is not None}
    valid_identity = chain is None or all(source["chain"] == chain for source in sources)
    valid_cursor = len(cursors) <= 1 and (
        chain in (None, "hyperliquid", "lighter", "bitcoin") or len(cursors) == 1
    )
    return {
        "passed": valid_identity and valid_cursor and not data["errors"] and bool(sources) and len(cursors) <= 1
                  and all(check["passed"] for check in checks),
        "source_errors": len(data["errors"]), "partial": data["partial"],
        "diagnostics": [re.sub(r"https?://\S+", "<endpoint>", message)
                        for message in data["errors"].values()],
        "common_cursor": next(iter(cursors)) if len(cursors) == 1 else None,
        "checks": checks,
        "sources": {source["source"]: {
            "positions": len(source["positions"]),
            "nonzero_positions": sum(nonzero(position) for position in source["positions"]),
            "unpriced_positions": sum(position.get("net_usd") is None
                                      for position in source["positions"]),
            "notices": len(source["notices"]),
        } for source in sources},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--binary", type=Path, default=Path("target/release/crypto-portfolio-tui"))
    parser.add_argument("--case", action="append", help="Selected manifest filename; repeat for several")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--validate-only", action="store_true", help="Offline config and coverage validation")
    args = parser.parse_args()
    if not args.manifest.is_file():
        parser.error(f"Benchmark manifest not found at {args.manifest}. Supply a local manifest.")
    manifest = json.loads(args.manifest.read_text())
    if manifest.get("schema_version") != 1:
        raise ValueError("Unsupported benchmark manifest version")
    chain = manifest["chain"]
    profiles = manifest["profiles"]
    gaps = {gap["family"] for gap in manifest.get("gaps", [])}
    quantity_checks = {(r["family"], r["source"]) for p in profiles
                       for r in p["requirements"] if not r.get("expect_unpriced_claim")}
    covered = set()
    files = set()
    for profile in profiles:
        if profile["file"] in files:
            raise ValueError("Duplicate profile filename")
        files.add(profile["file"])
        path = args.manifest.parent / profile["file"]
        config = tomllib.loads(path.read_text())
        if len(config.get("wallets", [])) != 1 or config["wallets"][0]["chains"] != [chain]:
            raise ValueError(f"{profile['file']}: expected exactly one {chain} wallet")
        if not profile.get("requirements"):
            raise ValueError(f"{profile['file']}: missing position requirements")
        for requirement in profile["requirements"]:
            if not isinstance(requirement.get("minimum", 1), int) or requirement.get("minimum", 1) < 1:
                raise ValueError("Coverage minimum must be positive")
            if not requirement.get("source") or not requirement.get("family"):
                raise ValueError("Coverage requires a source and family")
            if requirement.get("expect_unpriced_claim") and not all(
                requirement.get(key) for key in ("account", "id_contains", "name_contains")
            ):
                raise ValueError("Unpriced-claim checks require explicit custody identity and naming")
            if requirement.get("expect_unpriced_claim") and not (
                requirement.get("quantity_gap") in gaps
                or (requirement.get("quantity_family"), requirement["source"]) in quantity_checks
            ):
                raise ValueError("Unpriced custody requires a declared gap or a separate quantity check")
            covered.add(requirement["family"])
        if not profile.get("evidence"):
            raise ValueError(f"{profile['file']}: missing public discovery evidence")
        # Use the application's typed validation, without any provider calls.
        result = subprocess.run([str(args.binary.resolve()), "--config", str(path), "--check-config"],
                                capture_output=True, text=True, check=False)
        if result.returncode:
            raise ValueError(f"{profile['file']}: application config validation failed")
    missing = set(manifest["required_families"]) - covered - gaps
    if missing:
        raise ValueError(f"Unaccounted coverage families: {sorted(missing)}")
    if args.case and set(args.case) - files:
        raise ValueError("Selected case absent from manifest")
    if args.validate_only:
        print(f"Validated {len(profiles)} {chain} profiles; {len(covered)} covered families, {len(gaps)} explicit gaps; no network calls")
        return 0
    selected = [profile for profile in profiles if not args.case or profile["file"] in args.case]
    if not selected:
        parser.error("No profiles selected")
    results = []
    for profile in selected:
        start = time.monotonic()
        try:
            result = subprocess.run([str(args.binary.resolve()), "--config",
                                     str(args.manifest.parent / profile["file"]), "--once"],
                                    text=True, capture_output=True, timeout=420, check=False)
            if result.returncode not in (0, 2):
                raise ValueError("Collector failed before producing a usable snapshot")
            row = evaluate(json.loads(result.stdout), profile["requirements"], chain)
        except (subprocess.TimeoutExpired, ValueError, KeyError) as error:
            row = {"passed": False, "diagnostics": [str(error)]}
        row.update({"file": profile["file"], "elapsed_ms": round((time.monotonic() - start) * 1000)})
        results.append(row)
        print(json.dumps(row), flush=True)
    report = {"schema_version": 1, "chain": chain,
              "verified_at": datetime.now(timezone.utc).isoformat(),
              "passed": all(row["passed"] for row in results),
              "coverage_complete": not gaps and all(row["passed"] for row in results)
                                   and len(selected) == len(profiles),
              "gaps": manifest.get("gaps", []), "profiles": results}
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
