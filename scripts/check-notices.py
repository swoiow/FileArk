"""Compare the notice table against the locked, Windows runtime dependency graph."""

from __future__ import annotations

import json
import re
import subprocess
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
TARGETS = ("x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc")


def cargo(*args: str) -> str:
    # A failed query is a failed check, not an empty process substitution.
    return subprocess.run(("cargo", *args), cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE).stdout


def dependencies() -> set[tuple[str, str]]:
    metadata = json.loads(cargo("metadata", "--locked", "--no-deps", "--format-version", "1"))
    members = set(metadata["workspace_members"])
    workspace = {(p["name"], p["version"]) for p in metadata["packages"] if p["id"] in members}
    args = (
        "tree",
        "--workspace",
        "--color",
        "never",
        "--locked",
        "-e",
        "normal,no-proc-macro",
        "--prefix",
        "none",
        "--format",
        "{p}",
    )
    tree = cargo(*args, *(arg for target in TARGETS for arg in ("--target", target)))
    found: set[tuple[str, str]] = set()
    for line in tree.splitlines():
        if not line.strip():
            continue
        match = re.match(r"^(\S+) v(\S+)(?:\s|$)", line)
        if match is None:
            raise ValueError(f"unexpected cargo tree line: {line!r}")
        found.add((match[1], match[2]))
    if not found or not found - workspace:
        raise ValueError("empty runtime dependency inventory")
    # Only workspace-owned packages are excluded. Patched/vendor path crates
    # (for example unrar-ng) remain third-party runtime dependencies.
    return found - workspace


def notices() -> set[tuple[str, str]]:
    rows: set[tuple[str, str]] = set()
    for line in (ROOT / "THIRD-PARTY-NOTICES.md").read_text(encoding="utf-8").splitlines():
        if not line.startswith("| `"):
            continue
        match = re.match(r"^\| `([^`]+)` \| (\d+\.\d+\.\d+(?:[-+][\w.+-]+)?)", line)
        if match is None:
            raise ValueError(f"malformed notice row: {line}")
        name, version = match.groups()
        if (name, version) in rows:
            raise ValueError(f"duplicate notice row: {name} {version}")
        rows.add((name, version))
    return rows


def main() -> int:
    actual = dependencies()
    listed = notices()
    missing = sorted(actual - listed)
    stale = sorted(listed - actual)
    for name, version in missing:
        print(f"Missing/current dependency: {name} {version}")
    for name, version in stale:
        print(f"Stale/extra notice: {name} {version}")
    if missing or stale:
        return 1
    print(f"OK: {len(actual)} locked runtime dependency notices (x64 + arm64).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
