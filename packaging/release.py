# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Build a target archive, or generate SHA256SUMS after collecting all archives."""

import argparse
import hashlib
import tarfile
import tomllib
import zipfile
from pathlib import Path

from install import asset_names, version_number

ROOT = Path(__file__).resolve().parents[1]


def package(version, target, binary, dist, manifest=ROOT / "Cargo.toml"):
    version = version_number(version)
    with manifest.open("rb") as src:
        if tomllib.load(src)["package"]["version"] != version:
            raise ValueError("release version does not match Cargo.toml")
    if target not in {f"{cpu}-{system}" for cpu in ("x86_64", "aarch64")
                      for system in ("pc-windows-msvc", "apple-darwin", "unknown-linux-gnu")}:
        raise ValueError("unsupported release target")
    if not binary.is_file():
        raise FileNotFoundError(binary)
    dist.mkdir(parents=True, exist_ok=True)
    asset, executable = asset_names(version, target)
    archive = dist / asset
    if asset.endswith(".zip"):
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
            z.write(binary, executable)
    else:
        with tarfile.open(archive, "w:gz", dereference=True) as tar:
            tar.add(binary, arcname=executable)
    return archive


def checksums(dist):
    archives = sorted([*dist.glob("smokey-*.zip"), *dist.glob("smokey-*.tar.gz")])
    if not archives:
        raise ValueError("no release archives found")
    lines = []
    for archive in archives:
        with archive.open("rb") as src:
            lines.append(f"{hashlib.file_digest(src, 'sha256').hexdigest()}  {archive.name}\n")
    (dist / "SHA256SUMS").write_text("".join(lines), encoding="ascii", newline="\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("archive")
    build.add_argument("--version", required=True)
    build.add_argument("--target", required=True)
    build.add_argument("--binary", type=Path, required=True)
    for sub in (build, commands.add_parser("checksums")):
        sub.add_argument("--dist", type=Path, default=Path("dist"))
    args = parser.parse_args()
    if args.command == "archive":
        print(package(args.version, args.target, args.binary, args.dist))
    else:
        checksums(args.dist)
