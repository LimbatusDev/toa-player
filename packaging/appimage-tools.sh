#!/bin/sh
# Download a matching appimagetool and runtime for a native Linux build.
set -eu
arch=$(uname -m)
case "$arch" in
    x86_64)
        tool=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
        runtime=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
        ;;
    aarch64)
        tool=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
        runtime=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
        ;;
    *) echo "Unsupported AppImage architecture: $arch" >&2; exit 1 ;;
esac
mkdir -p "$1"
cd "$1"
curl -fsSL --retry 3 -o appimagetool \
    "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$arch.AppImage"
curl -fsSL --retry 3 -o runtime \
    "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$arch"
printf '%s  %s\n' "$tool" appimagetool "$runtime" runtime | sha256sum -c -
chmod +x appimagetool
