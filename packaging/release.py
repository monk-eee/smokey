# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Resolve release metadata, package native binaries, and checksum release assets."""

import argparse
import hashlib
import re
import tarfile
import tomllib
import zipfile
from pathlib import Path

from install import asset_names, version_number

ROOT = Path(__file__).resolve().parents[1]


def release_version(manifest=ROOT / "Cargo.toml", tag=None):
    with manifest.open("rb") as src:
        version = version_number(tomllib.load(src)["package"]["version"])
    if tag is not None and tag != f"v{version}":
        raise ValueError("release tag does not match Cargo.toml")
    if "+" in version or len(version) > 128:
        raise ValueError("release version cannot be used as an OCI image tag")
    return version


def package(version, target, binary, dist, manifest=ROOT / "Cargo.toml"):
    version = release_version(manifest, f"v{version_number(version)}")
    if target not in {f"{cpu}-{system}" for cpu in ("x86_64", "aarch64")
                      for system in ("pc-windows-msvc", "apple-darwin", "unknown-linux-gnu")}:
        raise ValueError("unsupported release target")
    if not binary.is_file():
        raise FileNotFoundError(binary)
    dist.mkdir(parents=True, exist_ok=True)
    asset, executable = asset_names(version, target)
    archive = dist / asset
    files = [(binary, executable), (ROOT / "LICENSE-MIT", "LICENSE-MIT"), (ROOT / "LICENSE-APACHE", "LICENSE-APACHE")]
    if asset.endswith(".zip"):
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
            for path, name in files:
                z.write(path, name)
    else:
        with tarfile.open(archive, "w:gz", dereference=True) as tar:
            for path, name in files:
                tar.add(path, arcname=name)
    return archive


def checksums(dist):
    archives = sorted([*dist.glob("smokey-*.zip"), *dist.glob("smokey-*.tar.gz")])
    if not archives:
        raise ValueError("no release archives found")
    lines = []
    for archive in sorted([*archives, *dist.glob("smokey-*-cargo.spdx.json")]):
        with archive.open("rb") as src:
            lines.append(f"{hashlib.file_digest(src, 'sha256').hexdigest()}  {archive.name}\n")
    (dist / "SHA256SUMS").write_text("".join(lines), encoding="ascii", newline="\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("version").add_argument("--tag")
    commands.add_parser("ghcr-image").add_argument("--repository", required=True)
    build = commands.add_parser("archive")
    build.add_argument("--version", required=True)
    build.add_argument("--target", required=True)
    build.add_argument("--binary", type=Path, required=True)
    for sub in (build, commands.add_parser("checksums")):
        sub.add_argument("--dist", type=Path, default=Path("dist"))
    args = parser.parse_args()
    if args.command == "archive":
        print(package(args.version, args.target, args.binary, args.dist))
    elif args.command == "checksums":
        checksums(args.dist)
    elif args.command == "version":
        print(release_version(tag=args.tag))
    else:
        repository = args.repository.lower()
        if not re.fullmatch(r"[a-z0-9-]+/[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*", repository):
            parser.error("expected a GitHub owner/repository usable as an OCI image name")
        print(f"ghcr.io/{repository}")
