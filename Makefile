.PHONY: format lint check build package package-build notices deb rpm appimage app dmg help
.DEFAULT_GOAL := help

HOST := $(shell uname -s)

format:
	cargo fmt --all

lint:
	cargo clippy --workspace --all-targets -- -D warnings

check:
	cargo check --workspace

build package-build:
	cargo build --workspace --release --locked

notices:
	sh packaging/notices.sh

ifeq ($(HOST),Linux)
package: deb rpm appimage

package-build: notices
deb rpm appimage: package-build
	@sh packaging/package.sh $@
else
deb rpm appimage:
	@echo "make $@ requires Linux" >&2
	@exit 1
endif

ifeq ($(HOST),Darwin)
package: dmg
app: build
dmg: app

app dmg:
	@sh packaging/package.sh $@
else
app dmg:
	@echo "make $@ requires macOS" >&2
	@exit 1
endif

ifeq ($(filter Linux Darwin,$(HOST)),)
package:
	@echo "Packaging requires Linux or macOS" >&2
	@exit 1
endif

help:
	@echo "make format    Format Rust sources"
	@echo "make lint      Run Clippy"
	@echo "make check     Type-check the workspace"
	@echo "make build     Build Toa in release mode"
	@echo "make notices   Refresh THIRD-PARTY-NOTICES from Cargo.lock"
	@echo "make package   Build all packages for this host in dist/"
	@echo "make deb       Build a Debian package (Linux)"
	@echo "make rpm       Build an RPM package (Linux)"
	@echo "make appimage  Build an AppImage (Linux)"
	@echo "make app       Build Toa.app (macOS)"
	@echo "make dmg       Build a disk image containing Toa.app (macOS)"
