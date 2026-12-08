# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
import tempfile
import unittest
from pathlib import Path

from install import install
from release import checksums, package
from release_notes import notes


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.dist = self.root / "v1.2.3"
        self.manifest = self.root / "Cargo.toml"
        self.manifest.write_text('[package]\nversion = "1.2.3"\n', encoding="utf-8")
        self.binary = self.root / "payload"
        self.binary.write_bytes(b"test release\x00")

    def archive(self, target, version="v1.2.3"):
        return package(version, target, self.binary, self.dist, self.manifest)

    def test_roundtrip(self):
        targets = ("x86_64-pc-windows-msvc", "aarch64-apple-darwin", "x86_64-unknown-linux-gnu")
        archives = [self.archive(target) for target in targets]
        checksums(self.dist)
        for target in targets:
            with self.subTest(target=target):
                dest = install("v1.2.3", target, self.root, self.root.as_uri())
                executable = "smokey.exe" if "windows" in target else "smokey"
                self.assertEqual((dest / executable).read_bytes(), self.binary.read_bytes())
        archives[0].write_bytes(b"modified")
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
            install("1.2.3", targets[0], self.root, self.root.as_uri())

    def test_release_version_must_match_manifest(self):
        with self.assertRaises(ValueError):
            self.archive("aarch64-apple-darwin", "v1.2.4")
        self.assertFalse(self.dist.exists())

    def test_exact_published_notes_only(self):
        changelog = "## [Unreleased]\n- future\n## [v1.2.3] - 2026-01-01\n- shipped\n## [v1.0.0]\n- old"
        self.assertEqual(notes(changelog, "1.2.3"), "- shipped")
        for text in (changelog.replace("1.2.3", "1.2.30"), "## [v1.2.3]\n<!-- TODO -->"):
            with self.assertRaises(ValueError):
                notes(text, "v1.2.3")
