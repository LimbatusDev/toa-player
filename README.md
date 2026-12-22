<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/branding/toa-logo.svg">
  <img align="right" height="88" src="assets/branding/toa-icon.svg" alt="Toa">
</picture>

# Toa

Toa is a desktop music player written in Rust, with a [Slint](https://slint.dev/)
interface and [Rodio](https://docs.rs/rodio/) audio playback.

## Run

Install stable Rust and Cargo. On macOS, install the Xcode Command Line Tools.
On Debian or Ubuntu, install `build-essential`, `pkg-config`, and `libasound2-dev`.

```sh
cargo run
```

Choose **Open file…** to start playing an MP3, FLAC, WAV, M4A, or Ogg Vorbis
file. **Stop** resets the track to the beginning. **Play** starts it again.

## Brand assets

- [App icon](assets/branding/toa-icon.svg) (SVG, 1024 × 1024) — the square icon used by the player window.
- [Toa logo](assets/branding/toa-logo.svg) (SVG, 420 × 600) — transparent with warm white lettering. Use it on a dark background such as `#070B40`.

## Architecture

`src/main.rs` wires the desktop adapter to the playback use case and selects
the audio backend. The core has no external dependencies.

```text
Slint desktop → PlaybackControls → Playback → AudioOutput → Rodio
                 inbound port                 outbound port
```

- `crates/toa-core/src/domain/` holds tracks and playback state.
- `crates/toa-core/src/application/` implements use cases, grouped by feature.
  `library/`, `queue/` and `session/` are reserved for v0.1.
- `crates/toa-core/src/ports/` defines the Rust traits for incoming commands
  and outgoing calls. Both kinds of adapters depend on these contracts.
- `src/adapters/inbound/` contains the Slint desktop adapter, with space for
  MPRIS and macOS media controls.
- `src/adapters/outbound/` contains the Rodio backend, with space for file
  discovery, metadata readers and local storage.
- `ui/` contains Slint views and components. `packaging/` reserves directories
  for `.deb`, `.rpm` and macOS app bundles.

To replace Rodio, implement `AudioOutput` in `src/adapters/outbound/audio/`
and pass the new backend to `Playback::new` in `src/main.rs`.

## Development

`build.rs` compiles `ui/app.slint` using the settings in `ui/slint-project.json`.

```sh
cargo fmt --all --check
make check
make lint
cargo test -p toa-core
```
