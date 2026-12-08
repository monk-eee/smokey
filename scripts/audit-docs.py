# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""Check that public docs resolve and the ADR index stays in sync.

Checks, all offline and deterministic:

* every relative Markdown link (and Markdown anchor) in root, ``docs/``, and
  ``.github/`` Markdown files resolves, with exact letter case;
* the same Markdown files contain no private product or environment names,
  including in headings and fenced examples;
* every ``docs/adr.d/NNNN-*.md`` record is linked from ``docs/adr.d/README.md``,
  has consecutive numbering starting at 0001 with no duplicates or gaps, and
  carries the same ``Status`` value as its index row.
"""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]
PRIVATE_NAME_RE = re.compile(
    r"fstop|pubdev|\bppe\b|learn-mcp|knowledge\s+service|knowledge-smoke|"
    r"\bks\b|taxonomy|quick\s+probe|suite-job/v1|init-job/v1",
    re.IGNORECASE,
)
FENCE_RE = re.compile(r"^\s*(```|~~~)")
CODE_SPAN_RE = re.compile(r"`[^`\n]*`")
INLINE_LINK_RE = re.compile(r"\]\(\s*(<[^>\n]+>|[^)\s]+)(?:\s+\"[^\"]*\")?\s*\)")
REFERENCE_LINK_RE = re.compile(r"^\s{0,3}\[[^\]\n]+\]:\s+(<[^>\n]+>|\S+)")
HEADING_RE = re.compile(r"^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$")
EXTERNAL_RE = re.compile(r"^[a-zA-Z][a-zA-Z0-9+.-]*:")
ADR_FILE_RE = re.compile(r"^(?P<num>\d{4})-.+\.md$")
ADR_ROW_RE = re.compile(r"^\|\s*\[.*\]\((?P<target>[^)\s]+)\)\s*\|\s*(?P<status>.*?)\s*\|\s*$")
ADR_STATUS_RE = re.compile(r"^- \*\*Status:\*\*[ \t]*(?P<status>.*?)[ \t]*$", re.M)
ADR_STATUS_VALUE_RE = re.compile(r"^(?:Proposed|Accepted|Rejected|Deprecated|Superseded by ADR-\d{4})$")


def read_text(path: Path) -> str:
    return path.read_text(encoding="utf-8")


def markdown_files(root: Path) -> list[Path]:
    files = set(root.glob("*.md"))
    for folder in ("docs", ".github"):
        folder_path = root / folder
        if folder_path.is_dir():
            files.update(folder_path.glob("**/*.md"))
    return sorted(files)


def prose_lines(text: str) -> list[tuple[int, str]]:
    lines: list[tuple[int, str]] = []
    fence = ""
    for number, line in enumerate(text.splitlines(), start=1):
        match = FENCE_RE.match(line)
        if match:
            marker = match.group(1)
            if not fence:
                fence = marker
            elif fence == marker:
                fence = ""
            continue
        if not fence:
            lines.append((number, line))
    return lines


def check_public_doc_hygiene(root: Path) -> list[str]:
    errors: list[str] = []
    for source in sorted(markdown_files(root), key=Path.as_posix):
        label = source.relative_to(root).as_posix()
        text = read_text(source)
        previous, number = 0, 1
        for match in PRIVATE_NAME_RE.finditer(text):
            number += text.count("\n", previous, match.start())
            previous = match.start()
            errors.append(f"{label}:{number}: private name in public Markdown")
    return errors


def slugify(heading: str) -> str:
    text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", heading)
    text = re.sub(r"[`*_~]", "", text).strip().lower()
    text = re.sub(r"[^\w\- ]", "", text)
    return text.replace(" ", "-")


def anchors(text: str) -> set[str]:
    seen: dict[str, int] = {}
    found: set[str] = set()
    for _, line in prose_lines(text):
        match = HEADING_RE.match(line)
        if not match:
            continue
        slug = slugify(match.group(2))
        count = seen.get(slug, 0)
        seen[slug] = count + 1
        found.add(slug if count == 0 else f"{slug}-{count}")
    return found


def link_targets(text: str) -> list[tuple[int, str]]:
    targets: list[tuple[int, str]] = []
    for number, line in prose_lines(text):
        stripped = CODE_SPAN_RE.sub("", line)
        found = [m.group(1) for m in INLINE_LINK_RE.finditer(stripped)]
        reference = REFERENCE_LINK_RE.match(stripped)
        if reference:
            found.append(reference.group(1))
        for target in found:
            targets.append((number, target.strip("<>")))
    return targets


def exists_exact(root: Path, path: Path) -> bool:
    try:
        relative = path.relative_to(root)
    except ValueError:
        return False
    current = root
    for part in relative.parts:
        if part in ("", "."):
            continue
        if not current.is_dir() or part not in {child.name for child in current.iterdir()}:
            return False
        current = current / part
    return True


def check_links(root: Path) -> list[str]:
    errors: list[str] = []
    anchor_cache: dict[Path, set[str]] = {}
    for source in markdown_files(root):
        label = source.relative_to(root).as_posix()
        for number, target in link_targets(read_text(source)):
            if not target or EXTERNAL_RE.match(target) or target.startswith("//"):
                continue
            raw_path, _, fragment = target.partition("#")
            resolved = source if not raw_path else (source.parent / unquote(raw_path)).resolve()
            if not exists_exact(root.resolve(), resolved):
                errors.append(f"{label}:{number}: broken link target '{target}'")
                continue
            if fragment and resolved.is_file() and resolved.suffix.lower() == ".md":
                if resolved not in anchor_cache:
                    anchor_cache[resolved] = anchors(read_text(resolved))
                if fragment.lower() not in anchor_cache[resolved]:
                    errors.append(f"{label}:{number}: missing anchor '#{fragment}' in '{resolved.name}'")
    return errors


def check_adrs(root: Path) -> list[str]:
    errors: list[str] = []
    adr_dir = root / "docs" / "adr.d"
    index = adr_dir / "README.md"
    if not index.is_file():
        return ["missing docs/adr.d/README.md"]

    indexed: dict[str, str] = {}
    for line in read_text(index).splitlines():
        match = ADR_ROW_RE.match(line)
        if match:
            indexed[match.group("target")] = match.group("status")

    numbered_files = sorted(
        path for path in adr_dir.iterdir() if path.is_file() and ADR_FILE_RE.match(path.name)
    )
    numbers: list[int] = []
    for path in numbered_files:
        m = ADR_FILE_RE.match(path.name)
        assert m
        numbers.append(int(m.group("num")))
        status_match = ADR_STATUS_RE.search(read_text(path))
        if not status_match:
            errors.append(f"docs/adr.d/{path.name}: missing '- **Status:** ...' header")
            continue
        status = status_match.group("status")
        if not ADR_STATUS_VALUE_RE.match(status):
            errors.append(f"docs/adr.d/{path.name}: invalid status '{status}'")
        if path.name not in indexed:
            errors.append(f"docs/adr.d/{path.name}: missing from docs/adr.d/README.md")
        elif indexed[path.name] != status:
            errors.append(
                f"docs/adr.d/{path.name}: status '{status}' != index status '{indexed[path.name]}'"
            )

    expected = list(range(1, len(numbers) + 1))
    if numbers != expected:
        errors.append(f"docs/adr.d: ADR numbers {numbers} are not consecutive 1..{len(numbers)}")

    actual_names = {p.name for p in numbered_files}
    for target in sorted(set(indexed) - actual_names):
        errors.append(f"docs/adr.d/README.md: indexed ADR '{target}' does not exist")

    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    args = parser.parse_args(argv)
    errors = check_links(args.root) + check_adrs(args.root) + check_public_doc_hygiene(args.root)
    if errors:
        print("Docs audit failed:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1
    print("Docs audit passed: links, anchors, ADR index, and public names checked.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
