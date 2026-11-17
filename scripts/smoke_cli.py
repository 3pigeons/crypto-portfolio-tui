#!/usr/bin/env python3
"""Exercise a built binary offline without reading a user's configuration."""

import json
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path


def smoke(binary: Path) -> None:
    binary = binary.resolve(strict=True)

    def run(*args: str) -> str:
        result = subprocess.run([str(binary), *args], check=True, capture_output=True, text=True, encoding="utf-8")
        return result.stdout

    manifest = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))
    expected = f"{manifest['package']['name']} {manifest['package']['version']}"
    if run("--version").strip() != expected:
        raise SystemExit("Binary version differs from Cargo.toml")
    if "--check-config" not in run("--help"):
        raise SystemExit("CLI help is missing --check-config")
    preview = run("--demo", "--preview")
    if "wallet assets" not in preview or "protocol positions" not in preview:
        raise SystemExit("Offline TUI preview is incomplete")

    # The shipped template deliberately contains a placeholder, not a live wallet.
    template = Path("portfolio.example.toml").read_text(encoding="utf-8")
    with tempfile.TemporaryDirectory(prefix="crypto-portfolio-smoke-") as directory:
        config = Path(directory) / "smoke.toml"
        config.write_text(template.replace("REPLACE_WITH_YOUR_PUBLIC_WALLET_ADDRESS", "11111111111111111111111111111111"), encoding="utf-8")
        result = json.loads(run("--config", str(config), "--check-config"))
        if result != {"valid": True, "chains": {"solana": {"wallets": 1}}}:
            raise SystemExit("Example configuration validation returned unexpected output")
        if list(Path(directory).iterdir()) != [config]:
            raise SystemExit("Offline config validation wrote unexpected files")
    print(f"Offline CLI smoke tests passed: {expected}")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("Usage: python3 scripts/smoke_cli.py <binary-path>")
    smoke(Path(sys.argv[1]))
