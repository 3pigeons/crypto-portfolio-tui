#!/usr/bin/env python3
"""Explicit live benchmark; the offline test suite never invokes providers."""
import argparse
import json
from pathlib import Path
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=Path("benchmarks/solana/manifest.json"))
    parser.add_argument("--binary", type=Path, default=Path("target/release/examples/solana_benchmark"))
    parser.add_argument("--include-stress", action="store_true")
    parser.add_argument("--case", action="append", help="Run a selected manifest filename; repeat to select several")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--validate-only", action="store_true", help="Validate manifest/config structure without network calls")
    args = parser.parse_args()
    if not args.manifest.is_file():
        parser.error(f"Benchmark manifest not found at {args.manifest}. Supply a local manifest with --manifest.")
    manifest = json.loads(args.manifest.read_text())
    if manifest.get("schema_version") != 1:
        raise ValueError("Unsupported benchmark manifest version")
    import tomllib

    cases = manifest["profiles"]
    covered = set()
    for case in cases:
        path = args.manifest.parent / case["file"]
        config = tomllib.loads(path.read_text())
        wallets = config.get("wallets", [])
        if len(wallets) != 1 or wallets[0].get("chains") != ["solana"]:
            raise ValueError(f"{case['file']}: expected one Solana wallet")
        if not case.get("stress"):
            covered.update(case["families"])
        if not case.get("stress") and not case.get("expected_sources"):
            raise ValueError(f"{case['file']}: missing required position coverage")
        for limits in [case.get("expected_sources", {}), case.get("expected_claims", {})]:
            if any(not isinstance(minimum, int) or minimum <= 0 for minimum in limits.values()):
                raise ValueError(f"{case['file']}: coverage minimums must be positive")
    missing = set(manifest["required_families"]) - covered
    if missing:
        raise ValueError(f"Missing sample families: {sorted(missing)}")
    if args.case and set(args.case) - {case["file"] for case in cases}:
        raise ValueError("Selected case is absent from the manifest")
    if args.validate_only:
        print(f"Validated {len(cases)} public profiles covering {len(covered)} families; no network calls")
        return 0
    selected = [case for case in cases
                if (not args.case or case["file"] in args.case)
                and (args.include_stress or not case.get("stress"))]
    if not selected:
        parser.error("No eligible profiles selected; stress cases require --include-stress")
    results = []
    for case in selected:
        command = [str(args.binary.resolve()), str(args.manifest.parent / case["file"])]
        for mint in case.get("expected_mints", []):
            command.extend(["--expect-mint", mint])
        for account in case.get("expected_accounts", []):
            command.extend(["--expect-account", account])
        try:
            run = subprocess.run(command, text=True, capture_output=True, timeout=200, check=False)
            rows = [json.loads(line) for line in run.stdout.splitlines() if line.startswith("{")]
            if len(rows) != 1:
                raise ValueError("Benchmark did not emit exactly one wallet result")
            row = rows[0]
            absent = []
            for source, minimum in case.get("expected_sources", {}).items():
                observed = row["sources"].get(source, {})
                if observed.get("nonzero_positions", 0) < minimum:
                    absent.append(source)
            for source, minimum in case.get("expected_claims", {}).items():
                if row["sources"].get(source, {}).get("positions", 0) < minimum:
                    absent.append(source)
            slots = {source["state_slot"] for source in row["sources"].values() if source.get("state_slot") is not None}
            passed = run.returncode == 0 and row["status"] == "complete" and row.get("expectations_met", False) and not absent
            result = {"case": case["file"], "passed": passed, "missing_sources": absent,
                      "common_slot": next(iter(slots)) if len(slots) == 1 else None, **row}
        except (subprocess.TimeoutExpired, ValueError, KeyError, json.JSONDecodeError) as error:
            result = {"case": case["file"], "passed": False, "status": "benchmark_failed", "diagnostics": [str(error)]}
        results.append(result)
        print(json.dumps(result), flush=True)
    report = {"schema_version": 1, "passed": all(row["passed"] for row in results), "results": results}
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
