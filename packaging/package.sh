#!/bin/sh
set -eu
umask 022

pkgid=$(cargo pkgid --locked -p toa)
version=${pkgid##*[@#]}
binary=${CARGO_TARGET_DIR:-target}/release/toa
icon=assets/branding/toa-icon.svg
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p dist

stage_linux() {
    install -Dm755 "$binary" "$work/root/usr/bin/toa"
    install -Dm644 packaging/toa.desktop "$work/root/usr/share/applications/toa.desktop"
    install -Dm644 "$icon" "$work/root/usr/share/icons/hicolor/scalable/apps/toa.svg"
    install -Dm644 LICENSE "$work/root/usr/share/$1/toa/LICENSE"
    install -Dm644 THIRD-PARTY-NOTICES "$work/root/usr/share/$1/toa/THIRD-PARTY-NOTICES"
}

case "$1" in
    deb)
        stage_linux doc
        install -m644 packaging/deb/copyright "$work/root/usr/share/doc/toa/copyright"
        arch=$(dpkg --print-architecture)
        # The required glibc version depends on the build host and Rust toolchain.
        glibc=$(objdump -p "$binary" | sed -n 's/.*GLIBC_\([0-9.]*\)$/\1/p' | sort -V | tail -1)
        : "${glibc:?Cannot determine the minimum glibc version for the Debian package}"
        mkdir "$work/root/DEBIAN"
        sed -e "s/@VERSION@/$version/" -e "s/@ARCH@/$arch/" -e "s/@GLIBC@/$glibc/" \
            packaging/deb/control > "$work/root/DEBIAN/control"
        dpkg-deb --root-owner-group --build "$work/root" dist/
        ;;
    rpm)
        stage_linux licenses
        rpmbuild -bb --quiet --define "_topdir $work" --define "toa_version $version" \
            packaging/rpm/toa.spec
        mv "$work"/RPMS/*/toa-*.rpm dist/
        ;;
    appimage)
        stage_linux licenses
        sh packaging/appimage-libs.sh > "$work/libs.tar"
        tar -xf "$work/libs.tar" -C "$work/root"
        install -m755 packaging/AppRun "$work/root/AppRun"
        ln -s usr/share/applications/toa.desktop "$work/root/toa.desktop"
        rsvg-convert -w 256 -h 256 "$icon" -o "$work/root/toa.png"
        ln -s toa.png "$work/root/.DirIcon"
        arch=$(uname -m)
        set -- "$work/root" "dist/Toa-$version-$arch.AppImage"
        if [ -n "${APPIMAGE_RUNTIME:-}" ]; then
            set -- --runtime-file "$APPIMAGE_RUNTIME" "$@"
        fi
        ARCH="$arch" appimagetool "$@"
        ;;
    app)
        contents=$work/Toa.app/Contents
        iconset=$work/Toa.iconset
        mkdir -p "$contents/MacOS" "$contents/Resources" "$iconset"
        install -m755 "$binary" "$contents/MacOS/toa"
        install -m644 LICENSE "$contents/Resources/LICENSE"
        install -m644 THIRD-PARTY-NOTICES "$contents/Resources/THIRD-PARTY-NOTICES"
        sed "s/@VERSION@/$version/g" packaging/macos/Info.plist > "$contents/Info.plist"
        for size in 16 32 128 256 512; do
            base=$iconset/icon_${size}x${size}
            sips -s format png -Z "$size" "$icon" --out "$base.png" >/dev/null
            sips -s format png -Z "$((size * 2))" "$icon" --out "$base@2x.png" >/dev/null
        done
        iconutil -c icns "$iconset" -o "$contents/Resources/Toa.icns"
        codesign --force --sign - "$work/Toa.app"
        rm -rf dist/Toa.app
        mv "$work/Toa.app" dist/
        ;;
    dmg)
        ditto dist/Toa.app "$work/Toa/Toa.app"
        ln -s /Applications "$work/Toa/Applications"
        if diskutil image create from --help >/dev/null 2>&1; then
            diskutil image create from --format UDZO "$work/Toa" "$work/Toa.dmg"
        else
            hdiutil create -volname Toa -srcfolder "$work/Toa" -format UDZO "$work/Toa.dmg"
        fi
        mv "$work/Toa.dmg" "dist/Toa-$version-$(uname -m).dmg"
        ;;
    *)
        echo "Unknown package format: $1" >&2
        exit 1
        ;;
esac
