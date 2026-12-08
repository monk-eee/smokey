from contextlib import redirect_stderr
import importlib.util
from io import StringIO
from pathlib import Path
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parent / "audit-docs.py"
SPEC = importlib.util.spec_from_file_location("audit_docs", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
assert SPEC and SPEC.loader
SPEC.loader.exec_module(MODULE)


class AuditDocsTests(unittest.TestCase):
    def test_valid_minimal_tree(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs" / "adr.d").mkdir(parents=True)
            (root / "README.md").write_text("# Skipped checks\n[ADR](docs/adr.d/README.md)\n", encoding="utf-8")
            (root / "docs" / "adr.d" / "README.md").write_text(
                "| [ADR-0001](0001-first.md) | Accepted |\n", encoding="utf-8"
            )
            (root / "docs" / "adr.d" / "0001-first.md").write_text(
                "# ADR-0001\n\n- **Status:** Accepted\n", encoding="utf-8"
            )
            self.assertEqual(MODULE.main(["--root", str(root)]), 0)

    def test_public_doc_hygiene_rejects_names_in_raw_markdown(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs" / "adr.d").mkdir(parents=True)
            (root / "docs" / "adr.d" / "README.md").write_text("# Decisions\n", encoding="utf-8")
            (root / "README.md").write_text(
                "# FsTop\nUse pubdev, (PPE), Learn-MCP or knowledge\n service.\n",
                encoding="utf-8",
            )
            (root / "docs" / "example.md").write_text(
                "```yaml\nname: knowledge-smoke\ntags: [KS, Taxonomy, 'Quick   Probe']\n"
                "versions: [suite-job/v1, init-job/v1]\n```\n", encoding="utf-8",
            )
            stderr = StringIO()
            with redirect_stderr(stderr):
                self.assertEqual(MODULE.main(["--root", str(root)]), 1)
            locations = [line.strip().split(": ", 1)[0] for line in stderr.getvalue().splitlines()[1:]]
            self.assertEqual(
                locations,
                ["- README.md:1"] + ["- README.md:2"] * 4
                + ["- docs/example.md:2"] + ["- docs/example.md:3"] * 3
                + ["- docs/example.md:4"] * 2,
            )

    def test_detects_status_mismatch_and_broken_link(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs" / "adr.d").mkdir(parents=True)
            (root / "README.md").write_text("[Broken](docs/nope.md)\n", encoding="utf-8")
            (root / "docs" / "adr.d" / "README.md").write_text(
                "| [ADR-0001](0001-first.md) | Accepted |\n", encoding="utf-8"
            )
            (root / "docs" / "adr.d" / "0001-first.md").write_text(
                "# ADR-0001\n\n- **Status:** Proposed\n", encoding="utf-8"
            )
            self.assertEqual(MODULE.main(["--root", str(root)]), 1)


if __name__ == "__main__":
    unittest.main()
