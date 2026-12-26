#!/bin/sh
set -eu
version=0.9.3
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Prefer a pinned local tool. Linux builders can bootstrap the upstream
# release without installing anything into the user's Cargo home.
tool=cargo-about
if ! cargo-about --version 2>/dev/null | grep -Fxq "cargo-about $version"; then
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) sha=3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4 ;;
        Linux-aarch64) sha=eb4d9ff6ebd2518152a8308729431a04b3836e71d2bd5ead7aea69f91a71162e ;;
        *) echo "Install cargo-about $version: cargo install --locked cargo-about --version $version" >&2; exit 1 ;;
    esac
    archive="cargo-about-$version-$(uname -m)-unknown-linux-musl"
    curl -fsSL --retry 3 -o "$work/tool.tar.gz" \
        "https://github.com/EmbarkStudios/cargo-about/releases/download/$version/$archive.tar.gz"
    printf '%s  %s\n' "$sha" "$work/tool.tar.gz" | sha256sum -c -
    tar xzf "$work/tool.tar.gz" -C "$work" "$archive/cargo-about"
    tool="$work/$archive/cargo-about"
fi

"$tool" generate --locked --fail -o "$work/notices" packaging/notices.hbs
sed 's/[[:space:]]*$//' "$work/notices" > "$work/clean"
grep -q '^  opus-pure ' "$work/clean"
grep -q '^  slint ' "$work/clean"
if ! cmp -s "$work/clean" THIRD-PARTY-NOTICES; then
    cp "$work/clean" THIRD-PARTY-NOTICES
fi
