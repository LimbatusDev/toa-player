"""Generate Scoop and WinGet manifests from the four published Windows assets."""

import hashlib
import json
from pathlib import Path
import re
import sys

version = sys.argv[1]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
    raise SystemExit("Expected a release version")

dist = Path("dist")
checksums = (dist / "SHA256SUMS").read_text().splitlines()
homepage = "https://github.com/LimbatusDev/toa-player"
architectures = {}
installers = {}


def digest(name):
    with (dist / name).open("rb") as asset:
        sha256 = hashlib.file_digest(asset, "sha256").hexdigest()
    if f"{sha256}  {name}" not in checksums:
        raise SystemExit(f"Missing or mismatched SHA256SUMS entry for {name}")
    return sha256


for arch, scoop_arch in (("x64", "64bit"), ("arm64", "arm64")):
    name = f"Toa-{version}-windows-{arch}"
    installers[arch] = digest(f"{name}-setup.exe").upper()
    architectures[scoop_arch] = {
        "url": f"{homepage}/releases/download/v{version}/{name}.zip",
        "hash": digest(f"{name}.zip"),
    }

manifest = {
    "version": version,
    "description": "Desktop player for local music and podcasts",
    "homepage": homepage,
    "license": "GPL-3.0-only",
    "architecture": architectures,
    "bin": "toa.exe",
    "shortcuts": [["toa.exe", "Toa"]],
}

output = dist / "manifests"
(output / "bucket").mkdir(parents=True, exist_ok=True)
(output / "bucket/toa.json").write_text(json.dumps(manifest, indent=4) + "\n")
(output / "winget").mkdir(exist_ok=True)
for template in Path(__file__).with_name("winget").glob("*.yaml.in"):
    text = template.read_text().replace("@VERSION@", version)
    for arch, checksum in installers.items():
        text = text.replace(f"@{arch.upper()}@", checksum)
    (output / "winget" / template.stem).write_text(text)
