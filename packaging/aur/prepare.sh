#!/usr/bin/env bash
# Run as an unprivileged Arch user in a directory containing the release DEBs and SHA256SUMS.
set -euo pipefail

version=$1
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || exit 1

checksum() {
    local sum
    sum=$(sha256sum "toa_${version}_$1.deb") || return 1
    if ! grep -Fxq "$sum" SHA256SUMS; then
        echo "Missing or mismatched SHA256SUMS entry for $1" >&2
        return 1
    fi
    echo "${sum%% *}"
}

amd64=$(checksum amd64)
arm64=$(checksum arm64)
sed -e "s/@VERSION@/$version/" -e "s/@AMD64@/$amd64/" -e "s/@ARM64@/$arm64/" \
    "$(dirname "$0")/PKGBUILD.in" > PKGBUILD
makepkg --printsrcinfo > .SRCINFO

# Only repackage the binaries; neither architecture needs to run in the builder.
for arch in x86_64 aarch64; do
    sed "s/^CARCH=.*/CARCH=$arch/" /etc/makepkg.conf > makepkg.conf
    makepkg --config "$PWD/makepkg.conf" --nodeps --cleanbuild --noarchive
    machine=$(readelf -h pkg/toa-player-bin/usr/bin/toa | awk '/Machine:/ {print $NF}')
    case "$arch:$machine" in
        x86_64:X86-64|aarch64:AArch64) ;;
        *) echo "Unexpected executable architecture: $machine for $arch" >&2; exit 1 ;;
    esac
done
