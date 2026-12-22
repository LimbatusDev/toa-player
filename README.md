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

## Development

`build.rs` compiles `ui/app.slint` using the settings in `ui/slint-project.json`.
`src/main.rs` connects the window to the playback code in `src/audio.rs`.

```sh
cargo fmt --check
cargo check
cargo clippy -- -D warnings
```
