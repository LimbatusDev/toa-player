#!/bin/sh
# Collect the native libraries and their notices from the same Ubuntu LTS
# as the release binary, even when appimagetool runs on a newer host.
set -eu
docker run --rm ubuntu:22.04 sh -eu -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update >&2
    packages="libxkbcommon-x11-0 libxkbcommon0 libxcb-xkb1 libx11-xcb1"
    apt-get install -y --no-install-recommends $packages >&2
    mkdir -p /stage/usr/lib
    for package in $packages; do
        library=$(dpkg-query -L "$package" | grep -E "/lib[^/]+[.]so[.][0-9]+$")
        test -f "$library"
        install -m644 "$library" /stage/usr/lib/
        install -Dm644 "/usr/share/doc/$package/copyright" "/stage/usr/share/doc/$package/copyright"
    done
    tar -C /stage -cf - usr
'
