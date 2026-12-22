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
- **Debian or Ubuntu:** `sudo apt install build-essential pkg-config libasound2-dev`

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
| `make build` | Build the workspace |
| `make check` | Check the workspace, including the Slint UI |
| `make format` | Format Rust source files |
| `make lint` | Run Clippy on all targets |
| `cargo test -p toa-core` | Run the playback tests |

The playback tests use a simulated audio output, so you can run them without
an audio device or music files.
