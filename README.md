<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/branding/toa-logo.svg">
    <img src="assets/branding/toa-icon.svg" height="88" alt="">
  </picture>
</p>

<h1 align="center">Toa</h1>

<p align="center">
  A simple desktop player for your local music files.<br>
  <strong>MP3 · FLAC · WAV · M4A / AAC · Ogg Vorbis · Opus</strong>
</p>

## Getting started

Download a Linux package from [Releases](https://github.com/LimbatusDev/toa-player/releases/latest)
or follow the instructions below to build from source.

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

Choose a music folder during setup or use **Library → Add folder…**. Toa
checks saved folders at startup and watches for new, changed and deleted
music files. **Rescan** runs an immediate check. To play files
directly, drop them or a folder onto the player, or use **Open file…** or
**Open folder…** in the sidebar.

Toa plays Ogg Opus recordings with either the `.opus` or `.ogg` extension.
It reads the stream header to distinguish Opus from Vorbis. You can open,
seek through and queue both formats without installing extra codecs.

On Linux, choose **Open With → Toa** in Nautilus or Dolphin. Set Toa as the
default player for a file type to play it with a double click. You can also run
`toa -- "first song.flac" second.mp3`. With a session bus, a second launch
opens the selection in the running player, in the order supplied.
Toa locks the local profile while running. Without session-bus forwarding,
a second process using that profile exits before opening the library.

**Cancel** discards the current scan and queued scans. Changes from earlier
completed scans stay in the library. A local scan checks cancellation between
directory entries and file reads.

Drag the wave to seek. Use the next and plus buttons on a song to play it
next or append it to the queue. Click the current song to open **Now playing**
and reorder or remove upcoming songs. The diagonal arrow switches between
compact and full views. On Linux, Toa exposes playback controls over MPRIS.

On Ubuntu and Fedora, Toa prefers native Wayland even when XWayland is
available. It uses X11 in X11 sessions and retries with X11 if Wayland
initialization fails and an X display is available. Both backends accept
local files and folders dragged from the file manager. A drop during setup
adds music to the library. After setup it opens the selection for playback.
The original files stay in place.

On Linux, Toa uses software rendering when every detected GPU render node
is VirtIO. This avoids a Mesa Vulkan crash when closing or hiding the window
in some virtual machines. An explicit `SLINT_BACKEND` takes precedence.
To try software rendering manually, run `SLINT_BACKEND=winit-software toa`.

On native Wayland, right-click the mini player and choose **Always on Top**
if the desktop offers it. This setting belongs to the window and may stay on
when you return to full view. For automatic pinning in compact mode only,
enable **Settings → General → Use XWayland** and restart Toa. This option
appears when an X display is available in a Wayland session.

On Linux, the tray uses KSNI over D-Bus and needs a desktop that supports
StatusNotifierItem. Without a tray host, `toa --hidden` opens a visible window
and closing it quits Toa. If the tray disappears while Toa is hidden, the
window reopens. Turning off **Media keys** keeps the tray controls available.

Click the heart beside the current song to add it to **Favorites**. Use
**Follow** on an artist's page to find them in **Favorites → Artists**. Toa saves these choices,
your library, queue and playback position locally. When you reopen the player,
press **Play** to resume. Edits while paused or stopped are saved after
300 ms of inactivity and again on exit.

On Linux and macOS, Toa keeps favorites, playlist entries, history and the
queue when it recognizes a renamed file in a watched folder. After upgrading,
let the first scan finish before renaming songs. Toa checks the filesystem
identity, size and modification time. Copies and ambiguous matches stay separate.

**Settings → Playback → Audio output** checks for new devices when opened and
every three seconds while visible. If the selected device disappears, you can
reconnect it or select another output.

With **Crossfade** set to zero, Toa queues the next decoder on the same
audio stream for gapless playback. Encoded silence in the recording is kept.
A nonzero crossfade uses overlapping playback instead.

Turn on **Settings → Playback → Normalize volume** to apply ReplayGain.
Track tags take priority over album tags. The matching peak limits positive
gain when available. Untagged audio plays at the selected volume.

### Audio spectrum

Open **Now playing → Spectrum** to see 64 frequency bands from 20 Hz to
20 kHz. Toa analyzes its own output locally, including EQ, ReplayGain,
crossfade and volume. Below 140 Hz, it uses a longer sample window to
distinguish nearby bass tones. Analysis stops when you pause, mute Toa,
minimize the window or leave the spectrum view.

### Privacy and offline listening

Read the [privacy notice](PRIVACY.md) ([Español](PRIVACY.es.md)) or open
**About Toa → Privacy**. **Settings → General → Offline mode** pauses internet
access and Discord while keeping local playback available. On Linux, disable
**Settings → Shortcuts → Desktop controls (MPRIS)** separately to stop sharing
metadata with the desktop session. Podcast subscriptions need an unlocked
system keyring (Secret Service on Linux) to store and retrieve encrypted links.

### Optional integrations

Choose **Set up** for each service you want in the final welcome step or in
**Settings → Integrations**. You can skip connecting accounts or choose
offline mode. All three are off by default. Only tracks with title and artist
tags are shared. Audio, file paths and local artwork stay on your device.

- **Last.fm:** [Register an API account](https://www.last.fm/api/account/create)
  and enter the API key and shared secret. Click **Connect**, authorize Toa
  in your browser, then click **Confirm access** in Toa.
- **ListenBrainz:** Paste the user token from your
  [ListenBrainz settings](https://listenbrainz.org/settings/) and click **Connect**.
- **Discord Rich Presence:** Create an application named Toa in the
  [Discord developer portal](https://discord.com/developers/applications)
  and enter its application ID. You can upload the Toa icon as a Rich Presence
  asset named `toa`. Run the Discord desktop app and allow activity sharing.
  Toa shows the title, artist, album and progress, marks pauses, and clears
  the activity when you stop playback or quit.

Last.fm and ListenBrainz receive the current song and a listen after half
the track or four minutes of playback, whichever comes first. Pauses and
seeking ahead don't add listening time. Last.fm also requires tracks longer
than 30 seconds. If the duration is unknown, Toa waits four minutes.

Toa stores credentials in the system keyring (Keychain on macOS, Secret
Service on Linux, Credential Manager on Windows) and pending listens in `integrations.sqlite3` alongside
your library. Failed deliveries are retried after temporary outages and on
restart. **Disconnect** stops sharing and clears pending listens for that
account. If the keyring is locked, unlock it and retry **Disconnect** or
restart Toa to finish removing the credential. Previously submitted history
stays on the service. A request already sent can still finish. When upgrading,
Toa discards pending listens with no linked account or with a pending credential
cleanup. Each new queue belongs to one service and account.

### Browse and select songs

Open **Search** in the sidebar to find a song, album or artist in your
library. Results update as you type.

In **Library → Songs**, sort or filter by title, artist, album, duration
(`m:ss`), year or genre. Click the arrow to reverse the order. The filter
ignores case and accents. **Library → Folders** shows the folders and
filenames in your music collection, even when tags are missing. Use **Up**
to return to the parent folder.

Click a song to play it. Ctrl-click (⌘-click on macOS) toggles individual
rows, and Shift-click selects a range. Right-click a selected row to play
the selection, add it to the queue or a playlist, or update favorites.
For one song, **Properties** shows its tags and path, and **Show in folder**
opens its location in the system file manager. Press Esc to dismiss the
menu or clear the selection.

### Playlists

Open **Playlists**, type a name and choose **Create**. Add the current song
or the full queue, including repeated songs. Use the arrows to reorder entries,
or click a row to start playing from there. To rename the selected list, type
its new name and choose **Rename**. Editing or deleting a list leaves the
current queue and audio files intact.

**Import M3U…** reads local UTF-8 .m3u and .m3u8 files, including extended
playlists. Relative paths resolve from the playlist folder. Toa skips missing
files, directories, unsupported formats and streaming URLs. An existing list
with the same name stays intact. **Export M3U…** writes UTF-8 with relative
paths for songs inside the destination folder and absolute paths elsewhere.

### Synchronized lyrics

Save a UTF-8 LRC file beside the track, for example **Río.lrc** beside
**Río.flac**, then open **Now playing → Lyrics**. Toa highlights the current
line and follows seeks. Click a line to jump to it. Multiple timestamps per
line and a global offset in milliseconds are supported.

If local lyrics are missing, **Search lyrics online** sends the tagged title
and artist, album and duration (when available) to LRCLIB. The lookup requires
title and artist tags and runs only on request. Toa saves synchronized results
next to local tracks when possible, preserving any existing `.lrc` or `.LRC`.

### Keyboard shortcuts

| Keys | Action |
| --- | --- |
| Space | Play or pause |
| ← / → | Seek back or forward 5 seconds |
| ↑ / ↓ | Raise or lower volume |
| M | Mute or restore volume |
| Ctrl+F / ⌘F | Focus search |
| Ctrl+O / ⌘O | Open files (hold Shift to open folders) |
| Ctrl+Shift+M / ⌘⇧M | Switch between compact and full views |
| Tab / Enter | Focus / activate a control |
| Esc | Close the current view, go back or leave the search field |

See the [accessibility statement](ACCESSIBILITY.md) for screen reader support,
known limitations and ways to report a barrier.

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
| [`crates/toa-core/`](crates/toa-core/) | Playback, queue, library, history, session management and ports |
| [`src/adapters/`](src/adapters/) | Desktop and media controls, audio output, file discovery, metadata and SQLite storage |
| [`assets/`](assets/) | App icon and logo |
| [`packaging/`](packaging/) | Linux package metadata, macOS bundle settings and packaging script |

### Architecture

Toa uses a hexagonal architecture. [`src/main.rs`](src/main.rs) connects the
dependency-free Rust core to the desktop, media, audio and storage adapters.
Slint and system media controls send the same commands to `Player`.

```text
Slint / media keys → worker → PlayerControls → Player
                                              ├─ Playback → PlaybackResolver + AudioOutput
                                              ├─ SourceRegistry → local files and catalogs
                                              ├─ MusicStore → SQLite
                                              └─ NowPlaying → media controls and integrations
```

`Player` queues scans, updates the library and listening history, and saves the
session. The worker owns `Player` and sends immutable snapshots to Slint.
Queue and library tracks are shared across timer updates. Scans, search
indexing, lyrics and playback observers run separately. Only the playback
timer requests `tick()` to handle track completion. Reading `status()` leaves
the queue unchanged.

### Adding a provider

The default build discovers local files and reads embedded tags, embedded
artwork and local LRC sidecars. Toa wires the compiled providers together
at startup in [`src/main.rs`](src/main.rs).

- **Music catalog:** implement [`CatalogProvider` and `PlaybackResolver`](crates/toa-core/src/ports/outbound/library.rs).
  Register each server or account with its own stable `SourceId` through
  [`SourceRegistry::register`](crates/toa-core/src/application/sources.rs)
  in `main.rs`. Use `register_parts` for separate catalog and lookup adapters.
  `Player::register_catalog` adds an instance at runtime, including a previously
  removed ID. Supply the corresponding adapter at startup to restore its settings.
  Settings → Sources lets you disable a catalog, set its sync timeout (default
  120 seconds) or remove a disabled instance. Disabling preserves cached listings.
  Removal drops the listing and retains queue, playlist and favorite references.
  Each `TrackId::Remote`
  combines that instance ID with a stable item key. Keep credentials, stream
  URLs and temporary cache paths out of both IDs. Mark a snapshot complete
  only after fetching every page: missing tracks are removed only for that
  source. Implement `catalog_with_context` for paginated or blocking reads.
  Check `ScanContext::should_stop` between pages and use `remaining()` to
  bound I/O. A late result is discarded. A blocked call prevents another sync
  of that instance until it returns. The optional `prepare_catalog` hook runs
  on the same worker after validation and deduplication. Stage files there
  and return cached paths promptly from `resolve`.
  [The mixed-queue test](src/tests.rs) exercises two servers with overlapping IDs.
- **Tags, artwork or lyrics:** add a reader to the corresponding
  [chain](crates/toa-core/src/ports/outbound/enrichment.rs) in registration
  order. Earlier nonempty fields take priority. A tagged title can replace
  a file-name fallback. Override `revision()` for configurable tag or artwork
  readers; include the adapter version and non-secret options with `cache_revision`.
  Network lyrics need explicit consent via `allow_network()` and
  receive only tagged song information after local providers miss.
- **Scrobbling:** implement the [protocol](src/adapters/outbound/integrations/provider.rs)
  and add `Registration::scrobbler::<MyService>()` to the
  [registry](src/adapters/outbound/integrations/mod.rs). Use `Registration::account`
  with a unique ID and title for a second account. The ID also scopes the
  keyring and pending listens. Descriptors drive the setup form. Add new
  localized labels in `ui/settings.slint` and the translation catalog.
- **Audio:** implement [`AudioOutput`](crates/toa-core/src/ports/outbound/playback.rs)
  and declare supported features in `AudioCapabilities`. Failed opens must
  leave the active stream playing. Connect device discovery and optional
  spectrum frames in `main.rs`.

### Commands

| Command | Description |
| --- | --- |
| `cargo run` | Launch the player |
| `make build` | Build the workspace in release mode using `Cargo.lock` |
| `make notices` | Regenerate the bundled third-party license texts from the locked dependency graph |
| `make check` | Check the workspace, including the Slint UI |
| `make format` | Format Rust source files |
| `make lint` | Run Clippy on all targets |
| `cargo test -p toa-core` | Test playback, queue and library logic |
| `cargo test -p toa --bin toa` | Test adapters, database upgrades and session restoration |
| `cargo test -p toa --bin toa large_library_timings -- --ignored --nocapture` | Measure grouping, indexing, search and sorting on 100,000 synthetic tracks |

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

Linux CI builds and installs the DEB on Ubuntu 24.04 and the RPM on Fedora 44.
It verifies the package version, architecture, license, executable, shared
libraries, desktop entry, MIME associations and icon.

The macOS bundle is signed ad hoc for local use. Public distribution requires
Developer ID signing and notarization.

#### Packages on GitHub Actions

The packaging workflows use the `distribution` environment. Allow the `main`
branch and `v*` tags. Choose **Actions → Package Toa → Run workflow** on
`main` to build the macOS DMG, Linux DEB/RPM and Windows executable.
Download the results from **Artifacts**.

After CI passes, push an annotated `vMAJOR.MINOR.PATCH` tag matching the
workspace version in `Cargo.toml`, e.g. `v0.1.0`. **Actions → Linux packages**
uses the tag message as release notes. Native Ubuntu 24.04 runners build
these six packages:

| CPU | Ubuntu | Fedora | AppImage |
| --- | --- | --- | --- |
| Intel/AMD 64-bit | `.deb` (amd64) | `.rpm` (x86_64) | `x86_64.AppImage` |
| ARM 64-bit | `.deb` (arm64) | `.rpm` (aarch64) | `aarch64.AppImage` |

The workflow verifies pinned versions of `appimagetool` and its runtime
before use. Once both builds succeed, it publishes a GitHub Release with
all six packages and `SHA256SUMS`. GitHub also provides source archives for
the tag. To verify a download, save `SHA256SUMS` in the same directory and
run `sha256sum --check --ignore-missing SHA256SUMS` on Linux. Make an
AppImage executable with `chmod +x` before running it.

## Contributing

See the [contributing guide](CONTRIBUTING.md) to report a bug, suggest a
feature or open a pull request. Please follow the [Code of Conduct](CODE_OF_CONDUCT.md).
To report a vulnerability privately, follow the [security policy](SECURITY.md).

## License

Toa and `toa-core` are licensed under the [GNU General Public License,
version 3 only](LICENSE) (`GPL-3.0-only`). Third-party dependencies retain
their respective licenses.

[THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES) covers the supported desktop targets.
Linux packaging regenerates it before compiling and installs a copy alongside
`LICENSE`. After changing dependencies, run `make notices` and commit the result.
The generator uses Python 3.11+ and `cargo-about` 0.9.3. The Linux script
can download the tool and verify its SHA-256 digest. To install it manually,
run `cargo install --locked cargo-about --version 0.9.3`. The generator checks
Cargo's runtime dependency tree for each desktop target and includes separate
copyright and notice files.
Review new licenses, native components and changes to the AppImage runtime
separately. Distribute the corresponding source alongside release binaries.
