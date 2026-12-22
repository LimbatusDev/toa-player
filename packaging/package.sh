#!/bin/sh
set -eu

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
}

case "$1" in
    deb)
        stage_linux
        arch=$(dpkg --print-architecture)
        mkdir "$work/root/DEBIAN"
        sed -e "s/@VERSION@/$version/g" -e "s/@ARCH@/$arch/g" \
            packaging/deb/control > "$work/root/DEBIAN/control"
        dpkg-deb --root-owner-group --build "$work/root" dist/
        ;;
    rpm)
        stage_linux
        rpmbuild -bb --define "_topdir $work" --define "toa_version $version" \
            packaging/rpm/toa.spec
        mv "$work"/RPMS/*/toa-*.rpm dist/
        ;;
    appimage)
        stage_linux
        ln -s usr/bin/toa "$work/root/AppRun"
        ln -s usr/share/applications/toa.desktop "$work/root/toa.desktop"
        ln -s usr/share/icons/hicolor/scalable/apps/toa.svg "$work/root/toa.svg"
        arch=$(uname -m)
        ARCH="$arch" appimagetool "$work/root" "dist/Toa-$version-$arch.AppImage"
        ;;
    app)
        contents=$work/Toa.app/Contents
        iconset=$work/Toa.iconset
        mkdir -p "$contents/MacOS" "$contents/Resources" "$iconset"
        install -m755 "$binary" "$contents/MacOS/toa"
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
        ditto dist/Toa.app "$work/Toa.app"
        ln -s /Applications "$work/Applications"
        hdiutil create -ov -volname Toa -srcfolder "$work" -format UDZO \
            "dist/Toa-$version-$(uname -m).dmg"
        ;;
esac
