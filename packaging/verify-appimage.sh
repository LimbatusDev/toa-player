#!/bin/sh
# Test the actual entry point on a fresh Jammy system, offline and without
# the XKB X11 libraries that are normally installed on a developer machine.
set -eu
docker build -q -t toa-appimage-test:jammy - <<'DOCKER'
FROM ubuntu:22.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    xvfb xdotool fonts-dejavu-core libasound2 libfontconfig1 libxi6 \
    libxcursor1 libxrandr2 libwayland-client0 libgl1 libgl1-mesa-dri \
    && ! dpkg-query -W libxkbcommon-x11-0 && useradd -m tester
USER tester
WORKDIR /home/tester
DOCKER
docker run --rm --init --network none -v "$1:/Toa.AppImage:ro" \
    -e XDG_RUNTIME_DIR=/tmp/runtime toa-appimage-test:jammy \
    timeout -k 5s 75s sh -eu -c '
        echo "Extracting AppImage"
        mkdir -m700 "$XDG_RUNTIME_DIR"
        /Toa.AppImage --appimage-extract >/dev/null
        echo "Starting Xvfb"
        Xvfb :93 -screen 0 1280x800x24 -nolisten tcp &
        export DISPLAY=:93
        sleep 2
        xdotool getdisplaygeometry
        echo "Starting Toa"
        ./squashfs-root/AppRun &
        pid=$!
        trap "kill $pid 2>/dev/null || true" EXIT
        for n in $(seq 1 30); do
            kill -0 "$pid"
            if xdotool search --onlyvisible --name "^Toa$"; then break; fi
            sleep 1
        done
        xdotool search --onlyvisible --name "^Toa$"
        sleep 12
        kill -0 "$pid"
        xdotool search --onlyvisible --name "^Toa$"
        grep -F "squashfs-root/usr/lib/libxkbcommon-x11.so.0" "/proc/$pid/maps" >/dev/null
        echo "Toa stayed visible on X11 using its bundled libxkbcommon-x11"
    '
