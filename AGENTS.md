# Toa

## Verification

- At the repo root, `cargo test` selects only the desktop package (`toa`). `cargo test -p toa-core` covers the core; `cargo test -p toa --bin toa` covers adapter and integration tests.
- To check the end-of-track race: `cargo test -p toa-core --test playback reading_status_before_next_does_not_skip_a_track_at_the_end -- --exact`.
- `make check` checks the workspace, including Slint compilation. `make lint` runs Clippy on all workspace targets with warnings denied. `cargo fmt --all --check` checks formatting; `make format` rewrites files.

## Playback boundaries

- Keep `crates/toa-core` dependency-free. Wire adapters in `src/main.rs`. Slint and media keys send the same `Command` through `PlayerControls`; keep Souvlaki types inside `src/adapters/inbound/media/`.
- `Player` coordinates scans, history and persistence. Run each `ScanJob` off the UI thread and return its result to `finish_scan` before taking the next job.
- Replace the current track only after `AudioOutput::play` succeeds. A failed open must leave the previous audio playing. Stop releases the device but retains the selected track and volume for replay.
- Only the playback timer drives `tick()` and automatic advancement. Use `status()` to render or inspect playback. Rodio releases the device when `poll_state()` detects an empty stream.
- `Cover.thumbnail` is optional, including for older SQLite rows. Fall back to `Cover.path`; only the metadata adapter knows cache filenames.
- `build.rs` follows `ui/slint-project.json` to compile `ui/app.slint`. Bind callbacks in `src/adapters/inbound/desktop/{controls,sources}.rs`; Cargo regenerates the Rust bindings.
- `FORMATS` in `src/adapters/outbound/filesystem/mod.rs` drives discovery and the file picker. Check Rodio features in `Cargo.toml` when changing it.
