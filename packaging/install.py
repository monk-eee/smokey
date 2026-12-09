# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Install a verified release into a new directory and print its path."""

import argparse
import hashlib
import platform
import re
import shutil
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path


def version_number(value):
    value = value.removeprefix("v")
    if not re.fullmatch(r"(?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2}(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?", value, re.ASCII):
        raise ValueError("expected a pinned release version, e.g. v0.1.0")
    return value


def host_target():
    arches = {"amd64": "x86_64", "x86_64": "x86_64", "arm64": "aarch64", "aarch64": "aarch64"}
    systems = {"Windows": "pc-windows-msvc", "Darwin": "apple-darwin", "Linux": "unknown-linux-gnu"}
    return f"{arches[platform.machine().lower()]}-{systems[platform.system()]}"


def asset_names(version, target):
    windows = target.endswith("-windows-msvc")
    return (f"smokey-{version}-{target}.{'zip' if windows else 'tar.gz'}",
            "smokey.exe" if windows else "smokey")


def asset_checksum(sums, asset):
    hashes = [line[:64] for line in sums
              if re.fullmatch(r"[a-fA-F0-9]{64} [ *]" + re.escape(asset), line)]
    if len(hashes) != 1:
        raise ValueError(f"expected exactly one SHA256SUMS entry for {asset}")
    return hashes[0].lower()


def install(version, target, dest_parent, base="https://github.com/monk-eee/smokey/releases/download"):
    version = version_number(version)
    asset, executable = asset_names(version, target)
    url = f"{base}/v{version}"
    with tempfile.TemporaryDirectory(dir=dest_parent) as tmp:
        archive = Path(tmp, asset)
        with urllib.request.urlopen(f"{url}/SHA256SUMS", timeout=60) as response:
            sums = response.read().decode("ascii").splitlines()
        expected = asset_checksum(sums, asset)
        with urllib.request.urlopen(f"{url}/{asset}", timeout=60) as response, archive.open("wb") as out:
            shutil.copyfileobj(response, out)
        with archive.open("rb") as src:
            digest = hashlib.file_digest(src, "sha256").hexdigest()
        if digest != expected:
            raise ValueError(f"SHA-256 mismatch for {asset}")
        binary = Path(tmp, executable)
        if asset.endswith(".zip"):
            with zipfile.ZipFile(archive) as z, z.open(executable) as src, binary.open("wb") as out:
                shutil.copyfileobj(src, out)
        else:
            with tarfile.open(archive, "r:gz") as tar:
                member = tar.getmember(executable)
                if not member.isfile():
                    raise ValueError("release executable must be a regular file")
                with tar.extractfile(member) as src, binary.open("wb") as out:
                    shutil.copyfileobj(src, out)
        binary.chmod(0o755)
        dest = Path(tempfile.mkdtemp(prefix="smokey-bin-", dir=dest_parent))
        binary.rename(dest / executable)
        return dest.resolve()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version")
    parser.add_argument("--temp-dir", type=Path, required=True)
    args = parser.parse_args()
    print(install(args.version, host_target(), args.temp_dir))
