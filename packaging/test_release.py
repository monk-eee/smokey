# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
import hashlib
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import unittest
import zipfile
from pathlib import Path

from install import install
from release import checksums, package
from release_notes import notes

ROOT = Path(__file__).resolve().parents[1]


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

    def cli(self, script, *args, check=True):
        return subprocess.run([sys.executable, ROOT / "packaging" / script, *args],
                              cwd=self.root, capture_output=True, text=True, check=check)

    def test_release_metadata_commands(self):
        version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
        for args in ([], ["--tag", f"v{version}"]):
            self.assertEqual(self.cli("release.py", "version", *args).stdout.strip(), version)
        self.assertNotEqual(self.cli("release.py", "version", "--tag", f"v{version}-other",
                                     check=False).returncode, 0)
        self.assertEqual(self.cli("release.py", "ghcr-image", "--repository", "Org/Repo").stdout.strip(),
                         "ghcr.io/org/repo")
        self.assertNotEqual(self.cli("release.py", "ghcr-image", "--repository", "Org/Repo:latest",
                                     check=False).returncode, 0)

    def test_archive_contents_and_bundle_checksums(self):
        version = self.cli("release.py", "version").stdout.strip()
        expected = {}
        targets = [f"{arch}-{system}" for arch in ("aarch64", "x86_64")
                   for system in ("pc-windows-msvc", "unknown-linux-gnu", "apple-darwin")]
        for target in targets:
            archive = Path(self.cli("release.py", "archive", "--version", version, "--target", target,
                                    "--binary", self.binary, "--dist", self.dist).stdout.strip())
            expected[archive.name] = hashlib.sha256(archive.read_bytes()).hexdigest()
            if archive.suffix == ".zip":
                with zipfile.ZipFile(archive) as z:
                    members = {name: z.read(name) for name in z.namelist()}
            else:
                with tarfile.open(archive) as tar:
                    members = {name: tar.extractfile(name).read() for name in tar.getnames()}
            exe = "smokey.exe" if "windows" in target else "smokey"
            self.assertEqual(members, {exe: self.binary.read_bytes(), **{
                name: (ROOT / name).read_bytes() for name in ("LICENSE-MIT", "LICENSE-APACHE")
            }})
        sbom = self.dist / f"smokey-{version}-cargo.spdx.json"
        sbom.write_bytes(b'{"spdxVersion":"SPDX-2.3"}')
        expected[sbom.name] = hashlib.sha256(sbom.read_bytes()).hexdigest()
        self.cli("release.py", "checksums", "--dist", self.dist)
        sums = "".join(f"{expected[name]}  {name}\n" for name in sorted(expected))
        self.assertEqual((self.dist / "SHA256SUMS").read_bytes(), sums.encode("ascii"))

    def test_release_notes_cli(self):
        changelog = self.root / "changelog"
        output = self.root / "notes"
        args = ("--version", "v1.2.3", "--changelog", changelog, "--output", output)
        changelog.write_text("## [Unreleased]\n- future\n", encoding="utf-8")
        self.assertNotEqual(self.cli("release_notes.py", *args, check=False).returncode, 0)
        self.assertFalse(output.exists())
        self.cli("release_notes.py", *args, "--preview")
        self.assertIn("Preview", output.read_text(encoding="utf-8"))
        changelog.write_text("## [v1.2.3]\n- shipped\n", encoding="utf-8")
        for flags in ([], ["--preview"]):
            self.cli("release_notes.py", *args, *flags)
            self.assertEqual(output.read_text(encoding="utf-8"), "- shipped\n")

    def test_exact_published_notes_only(self):
        changelog = "## [Unreleased]\n- future\n## [v1.2.3] - 2026-01-01\n- shipped\n## [v1.0.0]\n- old"
        self.assertEqual(notes(changelog, "1.2.3"), "- shipped")
        for text in (changelog.replace("1.2.3", "1.2.30"), "## [v1.2.3]\n<!-- TODO -->"):
            with self.assertRaises(ValueError):
                notes(text, "v1.2.3")
