#!/usr/bin/env python3
"""Check Cargo's source-file list without opening or printing private files."""

import sys
from pathlib import Path, PurePosixPath


def check(files: set[str]) -> None:
    required = {"LICENSE", "README.md", "AGENTS.md", "Cargo.lock", "portfolio.example.toml"}
    missing = required - files
    forbidden = {
        name
        for name in files
        if name in {
            "portfolio.toml", "config.toml", "activity-cache.json",
            "docs/user/public-samples.toml", "docs/user/thru-samples.toml",
        }
        or PurePosixPath(name).suffix in {".jsonl", ".pyc"}
        or "__pycache__" in PurePosixPath(name).parts
        or PurePosixPath(name).parts[0] in {"benchmarks", "snapshots", "target", "coverage", ".git"}
    }
    if missing or forbidden:
        raise SystemExit(f"Invalid source package: missing={sorted(missing)}, forbidden={sorted(forbidden)}")
    print(f"Source package checked: {len(files)} files; required files present, local data excluded")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("Usage: python3 scripts/check_package.py <cargo-package-file-list>")
    check(set(Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()))
