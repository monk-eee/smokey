import importlib.util
from pathlib import Path
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parent / "audit-structure.py"
SPEC = importlib.util.spec_from_file_location("audit_structure", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
assert SPEC and SPEC.loader
SPEC.loader.exec_module(MODULE)


class AuditStructureTests(unittest.TestCase):
    def _scaffold(self, root: Path) -> None:
        (root / "src" / "core").mkdir(parents=True)
        (root / "src" / "drivers").mkdir(parents=True)
        (root / "Cargo.toml").write_text(
            '[package]\nname = "smokey"\n\n[lints.rust]\nunsafe_code = "forbid"\n',
            encoding="utf-8",
        )
        (root / "src" / "core" / "mod.rs").write_text("pub const X: u8 = 1;\n", encoding="utf-8")
        (root / "src" / "drivers" / "http.rs").write_text("use crate::driver::StepDriver;\n", encoding="utf-8")
        (root / "src" / "drivers" / "mcp.rs").write_text("use crate::driver::StepDriver;\n", encoding="utf-8")

    def test_valid_single_crate_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._scaffold(root)
            self.assertEqual(MODULE.main(["--root", str(root)]), 0)

    def test_rejects_core_importing_drivers(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._scaffold(root)
            (root / "src" / "core" / "bad.rs").write_text("use crate::drivers::http;\n", encoding="utf-8")
            self.assertEqual(MODULE.main(["--root", str(root)]), 1)

    def test_rejects_cross_driver_import(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._scaffold(root)
            (root / "src" / "drivers" / "mcp.rs").write_text("use super::http::HttpDriver;\n", encoding="utf-8")
            self.assertEqual(MODULE.main(["--root", str(root)]), 1)

    def test_rejects_lifecycle_driver_importing_protocol_driver(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._scaffold(root)
            (root / "src" / "drivers" / "lifecycle.rs").write_text(
                "use crate::drivers::http::HttpDriver;\n", encoding="utf-8"
            )
            self.assertEqual(MODULE.main(["--root", str(root)]), 1)

    def test_rejects_protocol_driver_importing_lifecycle_driver(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._scaffold(root)
            (root / "src" / "drivers" / "lifecycle.rs").write_text(
                "use crate::driver::EnvironmentLifecycle;\n", encoding="utf-8"
            )
            self.assertEqual(MODULE.main(["--root", str(root)]), 0)
            (root / "src" / "drivers" / "mcp.rs").write_text(
                "use super::lifecycle::LifecycleCliAdapter;\n", encoding="utf-8"
            )
            self.assertEqual(MODULE.main(["--root", str(root)]), 1)


if __name__ == "__main__":
    unittest.main()
