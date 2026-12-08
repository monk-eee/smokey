# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Print the curated changelog section for one release; never fall back to Unreleased."""

import argparse
import re
from pathlib import Path

from install import version_number


def notes(changelog, version, preview=False):
    version = version_number(version)
    header = rf"^## \[v{re.escape(version)}\](?:[ \t]+-[ \t]+[^\n]+)?[ \t]*$"
    sections = list(re.finditer(header, changelog, re.MULTILINE))
    if not sections and preview:
        return f"Preview of v{version}; no curated release notes yet."
    if len(sections) != 1:
        raise ValueError(f"expected one changelog heading for v{version}")
    body = re.split(r"^## ", changelog[sections[0].end():], maxsplit=1, flags=re.MULTILINE)[0]
    body = re.sub(r"<!--.*?-->", "", body, flags=re.DOTALL).strip()
    if not body:
        raise ValueError(f"empty changelog section for v{version}")
    return body


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    versions = parser.add_mutually_exclusive_group(required=True)
    versions.add_argument("version", nargs="?")
    versions.add_argument("--version", dest="release_version")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--preview", action="store_true")
    parser.add_argument("--changelog", type=Path, default=Path(__file__).resolve().parents[1] / "CHANGELOG.md")
    args = parser.parse_args()
    body = notes(args.changelog.read_text(encoding="utf-8"), args.release_version or args.version, args.preview)
    if args.output:
        args.output.write_text(body + "\n", encoding="utf-8")
    else:
        print(body)
