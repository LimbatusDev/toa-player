"""Verify cargo-about's inventory against Cargo and include separate notices."""

import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib


def cargo(command, *args):
    return subprocess.check_output(
        ["cargo", command, "--locked", "--offline", *args], text=True
    )


text = Path(sys.argv[1]).read_text(encoding="utf-8")
inventory = set(re.findall(r"^  ([\w-]+) (\d+\.\d+\.\d+\S*)", text, re.MULTILINE))
packages = {
    (p["name"], p["version"]): p
    for p in json.loads(cargo("metadata", "--format-version=1"))["packages"]
}
required = set()
for target in tomllib.loads(Path("about.toml").read_text())["targets"]:
    tree = cargo(
        "tree",
        "-p",
        "toa",
        "--target",
        target,
        "-e",
        "normal,no-proc-macro",
        "--prefix",
        "none",
        "--format",
        "{p}",
    )
    required.update(re.findall(r"^([\w-]+) v(\S+)", tree, re.MULTILINE))

supplements = {}
for key in sorted(required):
    package = packages[key]
    root = Path(package["manifest_path"]).parent
    if key not in inventory:
        # cargo-about 0.9.3 misses keyring's macOS dependency, which shares
        # its name with a different version for iOS. Use the locked MIT files.
        if key[0] not in {"security-framework", "security-framework-sys"} or (
            package["license"] != "MIT OR Apache-2.0"
        ):
            sys.exit(f"Missing license in cargo-about report: {key}")
        license_text = (root / "LICENSE-MIT").read_text(encoding="utf-8")
        supplements.setdefault(license_text, []).append(key)
    for name in ("COPYRIGHT", "NOTICE", "NOTICE.txt", "THIRDPARTYNOTICES"):
        path = root / name
        if path.is_file():
            notice = path.read_text(encoding="utf-8")
            if notice.strip() not in text:
                supplements.setdefault(notice, []).append(key)

print("\n".join(line.rstrip() for line in text.splitlines()))
print("\n" + "=" * 72)
print("Additional copyright and license notices")
for notice, crates in supplements.items():
    print()
    for name, version in crates:
        print(
            f"  {name} {version}  {packages[name, version]['repository'] or ''}".rstrip()
        )
    print()
    print("\n".join(line.rstrip() for line in notice.rstrip().splitlines()))
