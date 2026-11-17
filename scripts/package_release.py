#!/usr/bin/env python3
"""Archive only the built binary and public getting-started files."""

import shutil
import sys
import tarfile
import tomllib
from pathlib import Path


def package(target: str) -> Path:
    targets = {
        "x86_64-unknown-linux-gnu",
        "aarch64-apple-darwin",
    }
    if target not in targets:
        raise SystemExit(f"Unsupported release target: {target}")
    manifest = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))
    name = manifest["package"]["name"]
    version = manifest["package"]["version"]
    binary = Path("target") / target / "release" / name
    if not binary.is_file():
        raise SystemExit(f"Build the release binary first: {binary}")

    directory = f"{name}-{version}-{target}"
    staging = Path("target/release-staging") / directory
    staging.mkdir(parents=True, exist_ok=True)
    files = [
        binary,
        Path("LICENSE"),
        Path("README.md"),
        Path("portfolio.example.toml"),
        Path("target/THIRD_PARTY_LICENSES.txt"),
    ]
    for source in files:
        shutil.copy2(source, staging / source.name)

    output = Path("target/release-assets")
    output.mkdir(parents=True, exist_ok=True)
    archive = output / (directory + ".tar.gz")
    # Add an explicit list so stale staging files and local wallet data cannot leak.
    with tarfile.open(archive, "w:gz") as bundle:
        for source in files:
            bundle.add(staging / source.name, arcname=f"{directory}/{source.name}")
    print(archive)
    return archive


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("Usage: python3 scripts/package_release.py <target-triple>")
    package(sys.argv[1])
