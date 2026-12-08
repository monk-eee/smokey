import importlib.util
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
            (root / "README.md").write_text("# Hello\n[ADR](docs/adr.d/README.md)\n", encoding="utf-8")
            (root / "docs" / "adr.d" / "README.md").write_text(
                "| [ADR-0001](0001-first.md) | Accepted |\n", encoding="utf-8"
            )
            (root / "docs" / "adr.d" / "0001-first.md").write_text(
                "# ADR-0001\n\n- **Status:** Accepted\n", encoding="utf-8"
            )
            self.assertEqual(MODULE.main(["--root", str(root)]), 0)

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
