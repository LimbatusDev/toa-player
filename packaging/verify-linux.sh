#!/bin/sh
# Run after installing the freshly built package in a disposable CI environment.
set -eu

# The clean Fedora installation has no Rust toolchain.
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')
case "$1" in
    deb)
        test "$(dpkg-query -W -f='${Version}' toa)" = "$version"
        test "$(dpkg-query -W -f='${Architecture}' toa)" = "$(dpkg --print-architecture)"
        files=$(dpkg-query -L toa)
        license=/usr/share/doc/toa/LICENSE
        cmp packaging/deb/copyright /usr/share/doc/toa/copyright
        ;;
    rpm)
        test "$(rpm -q --qf '%{VERSION}' toa)" = "$version"
        test "$(rpm -q --qf '%{ARCH}' toa)" = "$(uname -m)"
        test "$(rpm -q --qf '%{LICENSE}' toa)" = "GPL-3.0-only"
        files=$(rpm -ql toa)
        license=/usr/share/licenses/toa/LICENSE
        ;;
    *) exit 2 ;;
esac

desktop=/usr/share/applications/toa.desktop
icon=/usr/share/icons/hicolor/scalable/apps/toa.svg
notices=${license%/*}/THIRD-PARTY-NOTICES
for path in /usr/bin/toa "$desktop" "$icon" "$license" "$notices"; do
    echo "$files" | grep -Fx "$path"
    test -s "$path"
done
test -x /usr/bin/toa
cmp LICENSE "$license"
cmp THIRD-PARTY-NOTICES "$notices"
cmp packaging/toa.desktop "$desktop"
cmp assets/branding/toa-icon.svg "$icon"
desktop-file-validate "$desktop"
grep -Fx 'Exec=toa -- %F' "$desktop"
for type in mpeg flac vnd.wave x-wav mp4 aac ogg x-vorbis+ogg x-opus+ogg; do
    grep -F "audio/$type=" /usr/share/applications/mimeinfo.cache | grep -F 'toa.desktop;'
done

libraries=$(LC_ALL=C ldd /usr/bin/toa)
echo "$libraries"
if echo "$libraries" | grep -q 'not found'; then
    exit 1
fi
