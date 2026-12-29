#!/bin/sh
# Test the actual entry point on a fresh Jammy system, offline and without
# the XKB X11 libraries that are normally installed on a developer machine.
set -eu
docker build -q -t toa-appimage-test:jammy - <<'DOCKER'
FROM ubuntu:22.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    xvfb xauth xdotool dbus-x11 fonts-dejavu-core libasound2 libfontconfig1 libxi6 \
    libxcursor1 libxrandr2 libwayland-client0 libgl1 libgl1-mesa-dri \
    && ! dpkg-query -W libxkbcommon-x11-0
DOCKER
docker run --rm --network none --user 1000:1000 -v "$1:/Toa.AppImage:ro" \
    -e HOME=/tmp/home -e XDG_RUNTIME_DIR=/tmp/runtime toa-appimage-test:jammy \
    xvfb-run -a dbus-run-session -- sh -eu -c '
        mkdir -m700 "$HOME" "$XDG_RUNTIME_DIR"
        cd "$HOME"
        /Toa.AppImage --appimage-extract >/dev/null
        ./squashfs-root/AppRun &
        pid=$!
        trap "kill $pid 2>/dev/null || true" EXIT
        timeout 30 xdotool search --sync --onlyvisible --name "^Toa$"
        sleep 12
        kill -0 "$pid"
        xdotool search --onlyvisible --name "^Toa$"
        grep -F "squashfs-root/usr/lib/libxkbcommon-x11.so.0" "/proc/$pid/maps" >/dev/null
    '
