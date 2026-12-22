<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/branding/toa-logo.svg">
    <img src="assets/branding/toa-icon.svg" height="88" alt="">
  </picture>
</p>

<h1 align="center">Toa</h1>

<p align="center">
  A simple desktop player for your local music files.<br>
  <strong>MP3 · FLAC · WAV · M4A · Ogg Vorbis</strong>
</p>

## Getting started

### Requirements

Install [Git](https://git-scm.com/downloads) and [stable Rust with Cargo](https://rustup.rs/).
Then install the build tools for your system:

- **macOS:** `xcode-select --install` to install the Xcode Command Line Tools.
- **Debian or Ubuntu:** `sudo apt install build-essential pkg-config libasound2-dev libfontconfig1-dev`
- **Fedora:** `sudo dnf install gcc gcc-c++ make pkgconf-pkg-config alsa-lib-devel fontconfig-devel`

### Run from source

```sh
git clone https://github.com/LimbatusDev/toa-player.git
cd toa-player
cargo run
```

### Play a track

Click **Open file…** at the bottom of the sidebar and choose a track to start
listening. Use the round play button in the player bar to pause and resume, and
drag the volume slider next to it to adjust the sound.

The albums, playlists, lyrics and queue in the window are sample data that
show the design. They live in `ui/mock.slint`.

### Change language

Toa starts in English. Choose **Español** or **English** from the dropdown below
**Open file…** in the sidebar. The change takes effect immediately and Toa remembers your choice.

## Development

Toa is written in [Rust](https://www.rust-lang.org/), with [Slint](https://slint.dev/)
for the desktop interface and [Rodio](https://docs.rs/rodio/) for audio playback.

### Project structure

| Directory | What you'll find |
| --- | --- |
| [`ui/`](ui/) | The [main window](ui/app.slint), reusable Slint components and [translations](ui/translations/) |
| [`crates/toa-core/`](crates/toa-core/) | Track state, playback logic and interfaces |
| [`src/adapters/`](src/adapters/) | [Desktop callbacks](src/adapters/inbound/desktop/mod.rs) and [audio output](src/adapters/outbound/audio/rodio.rs) |
| [`assets/`](assets/) | App icon and logo |
| [`packaging/`](packaging/) | Linux package metadata, macOS bundle settings and packaging script |

### Architecture

Toa uses a hexagonal architecture. The playback core has no external dependencies.
[`src/main.rs`](src/main.rs) connects it to the desktop and audio adapters.

```text
Slint → PlaybackControls → Playback → AudioOutput → Rodio
```

### Commands

| Command | Description |
| --- | --- |
| `cargo run` | Launch the player |
| `make build` | Build the workspace in release mode using `Cargo.lock` |
| `make check` | Check the workspace, including the Slint UI |
| `make format` | Format Rust source files |
| `make lint` | Run Clippy on all targets |
| `cargo test -p toa-core` | Run the playback tests |

The playback tests use a simulated audio output, so you can run them without
an audio device or music files.

### Packaging

Run `make package` to build all formats for the current OS and CPU architecture,
or choose one target below. Packages use the version in `Cargo.toml` and go
into `dist/`. Install the tools for each format you want to build.

| Command | Output | Additional tools |
| --- | --- | --- |
| `make deb` | Debian / Ubuntu `.deb` | Linux: `dpkg`, `binutils` |
| `make rpm` | Fedora / openSUSE `.rpm` | Linux: `rpmbuild` (`rpm-build` on Fedora, `rpm` on Debian) |
| `make appimage` | Linux `.AppImage` | Linux: [appimagetool](https://github.com/AppImage/appimagetool/releases) on `PATH` and `rsvg-convert` (`librsvg2-bin` on Debian, `librsvg2-tools` on Fedora) |
| `make app` | `Toa.app` | macOS system tools |
| `make dmg` | `.dmg` with `Toa.app` and an Applications shortcut | macOS system tools |

For Linux, build on the oldest distribution you plan to support. The AppImage
uses the host's glibc, ALSA, Fontconfig and display libraries. `appimagetool`
downloads its runtime during packaging.

The macOS bundle is signed ad hoc for local use. Public distribution requires
Developer ID signing and notarization.
