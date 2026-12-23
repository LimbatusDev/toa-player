#!/bin/sh
# Run after installing the freshly built package in a disposable CI environment.
set -eu

pkgid=$(cargo pkgid --locked -p toa)
version=${pkgid##*[@#]}
case "$1" in
    deb)
        test "$(dpkg-query -W -f='${Version}' toa)" = "$version"
        test "$(dpkg-query -W -f='${Architecture}' toa)" = "$(dpkg --print-architecture)"
        files=$(dpkg-query -L toa)
        ;;
    rpm)
        test "$(rpm -q --qf '%{VERSION}' toa)" = "$version"
        test "$(rpm -q --qf '%{ARCH}' toa)" = "$(uname -m)"
        files=$(rpm -ql toa)
        ;;
    *) exit 2 ;;
esac

desktop=/usr/share/applications/toa.desktop
icon=/usr/share/icons/hicolor/scalable/apps/toa.svg
for path in /usr/bin/toa "$desktop" "$icon"; do
    echo "$files" | grep -Fx "$path"
    test -s "$path"
done
test -x /usr/bin/toa
cmp packaging/toa.desktop "$desktop"
cmp assets/branding/toa-icon.svg "$icon"
desktop-file-validate "$desktop"
grep -Fx 'Exec=toa -- %F' "$desktop"
for type in mpeg flac vnd.wave x-wav mp4 aac ogg x-vorbis+ogg; do
    grep -F "audio/$type=" /usr/share/applications/mimeinfo.cache | grep -F 'toa.desktop;'
done

libraries=$(LC_ALL=C ldd /usr/bin/toa)
echo "$libraries"
if echo "$libraries" | grep -q 'not found'; then
    exit 1
fi
