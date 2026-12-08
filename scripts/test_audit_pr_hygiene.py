import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parent / "audit-pr-hygiene.py"
SPEC = importlib.util.spec_from_file_location("audit_pr_hygiene", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
assert SPEC and SPEC.loader
SPEC.loader.exec_module(MODULE)


class AuditPrHygieneTests(unittest.TestCase):
    def _run(self, body: str | None) -> int:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "event.json"
            path.write_text(json.dumps({"pull_request": {"body": body}}), encoding="utf-8")
            return MODULE.main([str(path)])

    def test_accepts_checked_and_na_body(self) -> None:
        self.assertEqual(self._run("- [x] Verified\n- N/A — docs only\n"), 0)

    def test_rejects_unchecked_box(self) -> None:
        self.assertEqual(self._run("- [x] Done\n- [ ] Forgot this\n"), 1)

    def test_accepts_empty_or_null_body(self) -> None:
        self.assertEqual(self._run(None), 0)
        self.assertEqual(self._run(""), 0)


if __name__ == "__main__":
    unittest.main()
