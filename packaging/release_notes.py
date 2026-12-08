# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Print the curated changelog section for one release; never fall back to Unreleased."""

import argparse
import re
from pathlib import Path

from install import version_number


def notes(changelog, version):
    version = version_number(version)
    header = rf"^## \[v{re.escape(version)}\](?:[ \t]+-[ \t]+[^\n]+)?[ \t]*$"
    sections = list(re.finditer(header, changelog, re.MULTILINE))
    if len(sections) != 1:
        raise ValueError(f"expected one changelog heading for v{version}")
    body = re.split(r"^## ", changelog[sections[0].end():], maxsplit=1, flags=re.MULTILINE)[0]
    body = re.sub(r"<!--.*?-->", "", body, flags=re.DOTALL).strip()
    if not body:
        raise ValueError(f"empty changelog section for v{version}")
    return body


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version")
    parser.add_argument("--changelog", type=Path, default=Path(__file__).resolve().parents[1] / "CHANGELOG.md")
    args = parser.parse_args()
    print(notes(args.changelog.read_text(encoding="utf-8"), args.version))
