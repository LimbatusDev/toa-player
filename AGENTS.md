# Toa

## Verification

- At the repo root, `cargo test` selects only the desktop package (`toa`). Use `cargo test -p toa-core` for playback logic. Its `TestOutput` needs no audio device or music files.
- One regression test: `cargo test -p toa-core --test playback failed_open_keeps_the_current_track -- --exact`.
- `make check` checks the workspace, including Slint compilation. `make lint` runs Clippy on all workspace targets with warnings denied. `cargo fmt --all --check` checks formatting; `make format` rewrites files.

## Playback boundaries

- Keep `crates/toa-core` dependency-free. Define ports there, implement adapters in `src/adapters/`, and wire them in `src/main.rs`. The desktop adapter calls `PlaybackControls`; `Playback` drives `AudioOutput`.
- Replace the current track only after `AudioOutput::play` succeeds. A failed open must leave the previous audio playing. Stop releases the device but retains the selected track and volume for replay.
- Slint’s refresh timer drives `Playback::poll`. Rodio’s `poll_state` releases the device when a track ends. Preserve that cleanup when changing refresh behavior.
- `build.rs` follows `ui/slint-project.json` to compile `ui/app.slint`. Edit Slint declarations there and bind callbacks in `src/adapters/inbound/desktop/mod.rs`; Cargo regenerates the Rust bindings.
- When changing audio formats, check Rodio features in `Cargo.toml`, the desktop file picker filter, and the format list in `ui/app.slint`.
