# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
import hashlib
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from homebrew import formula


class HomebrewTests(unittest.TestCase):
    version = "1.2.3-rc.1"

    def setUp(self):
        self.assets = {}
        for os_name, system in (("macos", "apple-darwin"), ("linux", "unknown-linux-gnu")):
            for cpu, machine in (("arm", "aarch64"), ("intel", "x86_64")):
                asset = f"smokey-{self.version}-{machine}-{system}.tar.gz"
                self.assets[os_name, cpu] = asset, hashlib.sha256(asset.encode()).hexdigest()
        self.sums = [f"{digest}  {asset}" for asset, digest in self.assets.values()]

    def test_formula_cli_selects_the_matching_verified_archive_for_each_host(self):
        with tempfile.TemporaryDirectory() as tmp:
            sums, output = Path(tmp, "SHA256SUMS"), Path(tmp, "smokey.rb")
            sums.write_text("\n".join([*reversed(self.sums), "0" * 64 + "  other.zip"]))
            subprocess.run([sys.executable, Path(__file__).with_name("homebrew.py"),
                            "--version", "v" + self.version, "--checksums", sums,
                            "--repo", "sample/smokey", "--output", output], check=True)
            text = output.read_text()
        for (os_name, cpu), (asset, digest) in self.assets.items():
            block = text.split(f"  on_{os_name} do\n")[1].split("\n  end")[0]
            body = block.split(f"    on_{cpu} do\n")[1].split("\n    end")[0]
            url = f"https://github.com/sample/smokey/releases/download/v{self.version}/{asset}"
            self.assertEqual(body.strip().splitlines(), [f'url "{url}"', f'      sha256 "{digest}"'])
        self.assertIn('bin.install "smokey"', text)
        self.assertIn('assert_equal "smokey #{version}", shell_output("#{bin}/smokey --version").strip', text)

    def test_rejects_missing_ambiguous_or_malformed_required_hash(self):
        for entries in (self.sums[1:], self.sums + self.sums[:1],
                        [re.sub(r"^.", "Z", self.sums[0]), *self.sums[1:]]):
            with self.subTest(entries=entries), self.assertRaises(ValueError):
                formula(self.version, entries, "sample/smokey")

    def test_rejects_wrong_version_and_invalid_url_components(self):
        for version, repo in (("1.2.3", "sample/smokey"), ("1.2.x", "sample/smokey"),
                              (self.version, 'sample/"smokey')):
            with self.subTest(version=version, repo=repo), self.assertRaises(ValueError):
                formula(version, self.sums, repo)
