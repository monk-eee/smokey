# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""Enforce ADR-0002 single-crate module boundaries, unsafe_code=forbid, and file length caps.

Checks, all offline and deterministic:

* ``Cargo.toml`` sets ``[lints.rust] unsafe_code = "forbid"``;
* ``src/core/`` never imports ``crate::drivers`` (keeps core pure and socket-free);
* driver modules under ``src/drivers/`` never import sibling driver modules;
* every ``.rs`` file under ``src/`` has fewer than 2000 lines
  (files in the 1000..1999 watch band are surfaced as informational notices).
"""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
HARD_LINE_LIMIT = 2000
SOFT_WATCH_LINES = 1000
CORE_IMPORT_DRIVERS_RE = re.compile(r"\b(?:crate|super)::drivers\b")
SIBLING_DRIVER_IMPORT_RE = re.compile(r"\b(?:crate::drivers|super)::(http|mcp|exec|lifecycle)\b")


def check_lints(root: Path) -> list[str]:
    errors: list[str] = []
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    unsafe_lint = manifest.get("lints", {}).get("rust", {}).get("unsafe_code")
    if unsafe_lint != "forbid":
        errors.append("Cargo.toml must set [lints.rust] unsafe_code = 'forbid'")
    return errors


def check_module_boundaries(root: Path) -> list[str]:
    errors: list[str] = []
    core_dir = root / "src" / "core"
    if core_dir.is_dir():
        for path in sorted(core_dir.rglob("*.rs")):
            text = path.read_text(encoding="utf-8")
            if CORE_IMPORT_DRIVERS_RE.search(text):
                rel = path.relative_to(root).as_posix()
                errors.append(f"{rel}: src/core/ must not import crate::drivers (ADR-0002)")

    drivers_dir = root / "src" / "drivers"
    if drivers_dir.is_dir():
        for path in sorted(drivers_dir.rglob("*.rs")):
            if path.name == "mod.rs":
                continue
            own_name = path.stem if path.parent == drivers_dir else path.parent.name
            text = path.read_text(encoding="utf-8")
            for match in SIBLING_DRIVER_IMPORT_RE.finditer(text):
                target = match.group(1)
                if target != own_name:
                    rel = path.relative_to(root).as_posix()
                    errors.append(
                        f"{rel}: driver '{own_name}' must not import sibling driver '{target}' (ADR-0002)"
                    )
    return errors


def check_source_lengths(root: Path) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    warnings: list[str] = []
    src_dir = root / "src"
    if src_dir.is_dir():
        for path in sorted(src_dir.rglob("*.rs")):
            lines = len(path.read_text(encoding="utf-8").splitlines())
            rel = path.relative_to(root).as_posix()
            if lines >= HARD_LINE_LIMIT:
                errors.append(f"{rel}: {lines} lines exceeds hard limit {HARD_LINE_LIMIT}")
            elif lines >= SOFT_WATCH_LINES:
                warnings.append(
                    f"{rel}: {lines} lines (soft watch band {SOFT_WATCH_LINES}..{HARD_LINE_LIMIT - 1})"
                )
    return errors, warnings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    args = parser.parse_args(argv)
    errors = check_lints(args.root) + check_module_boundaries(args.root)
    length_errors, warnings = check_source_lengths(args.root)
    errors.extend(length_errors)
    for warn in warnings:
        print(f"watch: {warn}")
    if errors:
        print("Structure audit failed:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1
    print("Structure audit passed: single crate, downward module boundaries, unsafe_code=forbid, line caps clean.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
