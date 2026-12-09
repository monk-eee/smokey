# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Generate a Homebrew formula from the native release archive checksums."""

import argparse
import re
from pathlib import Path

from install import asset_checksum, asset_names, version_number


def formula(version, sums, repo):
    version = version_number(version)
    if not re.fullmatch(r"[A-Za-z0-9-]+/[A-Za-z0-9_-][A-Za-z0-9._-]*", repo):
        raise ValueError("expected a GitHub owner/repository")
    homepage = f"https://github.com/{repo}"
    lines = ["class Smokey < Formula", '  desc "Run declarative smoke tests and scenarios"',
             f'  homepage "{homepage}"', f'  version "{version}"',
             '  license any_of: ["MIT", "Apache-2.0"]', ""]
    for os_name, system in (("macos", "apple-darwin"), ("linux", "unknown-linux-gnu")):
        lines.append(f"  on_{os_name} do")
        for arch, machine in (("arm", "aarch64"), ("intel", "x86_64")):
            asset, _ = asset_names(version, f"{machine}-{system}")
            digest = asset_checksum(sums, asset)
            lines.extend([f"    on_{arch} do",
                          f'      url "{homepage}/releases/download/v{version}/{asset}"',
                          f'      sha256 "{digest}"', "    end"])
        lines.extend(["  end", ""])
    lines.extend(["  def install", '    bin.install "smokey"', "  end", "", "  test do",
                  '    assert_equal "smokey #{version}", shell_output("#{bin}/smokey --version").strip',
                  "  end", "end", ""])
    return "\n".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True)
    parser.add_argument("--repo", default="monk-eee/smokey")
    parser.add_argument("--checksums", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    sums = args.checksums.read_text(encoding="ascii").splitlines()
    args.output.write_text(formula(args.version, sums, args.repo), encoding="utf-8", newline="\n")
