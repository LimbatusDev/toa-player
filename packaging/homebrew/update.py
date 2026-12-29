"""Render the verified release in a checkout of ragnarok22/homebrew-tap."""

import re
import sys
from pathlib import Path

version, checksum = sys.argv[1:]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version) or not re.fullmatch(
    r"[0-9a-f]{64}", checksum
):
    raise SystemExit("Expected a release version and SHA-256 digest")

cask = Path("Casks/toa.rb")
if cask.exists():
    previous = re.search(r'^\s*version "([0-9.]+)"', cask.read_text(), re.MULTILINE)
    if not previous:
        raise SystemExit("Cannot determine the current Toa version")
    if tuple(map(int, previous[1].split("."))) >= tuple(map(int, version.split("."))):
        print(f"Tap already has {previous[1]}; skipping {version}.")
        sys.exit(0)

template = Path(__file__).with_name("toa.rb.in").read_text()
cask.write_text(template.replace("@VERSION@", version).replace("@SHA256@", checksum))

readme = Path("README.md")
text = readme.read_text()
row = f"| [Toa](https://github.com/LimbatusDev/toa-player) | Desktop player for local music and podcasts | {version} |"
install = "brew install --cask ragnarok22/tap/toa"
if "| [Toa](" in text:
    text = re.sub(r"^\| \[Toa\]\(.*$", row, text, flags=re.MULTILINE)
else:
    # Keep the tap's table and installation examples together on first publish.
    start = text.index("### Casks")
    end = text.index("\n\n```sh", start)
    text = text[:end] + "\n" + row + text[end:]
    end = text.index("\n```", text.index("brew install --cask", start))
    text = text[:end] + "\n" + install + text[end:]
readme.write_text(text)
