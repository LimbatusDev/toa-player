# Developing Toa

Toa uses [Rust](https://www.rust-lang.org/), [Slint](https://slint.dev/) for
the desktop interface and [Rodio](https://docs.rs/rodio/) for audio playback.
See the [contributing guide](../CONTRIBUTING.md) before opening a pull request.

## Run from source

Install [Git](https://git-scm.com/downloads) and [stable Rust with Cargo](https://rustup.rs/).
The [toolchain file](../rust-toolchain.toml) selects Rustfmt and Clippy.
Install the build tools for your system:

- **macOS:** `xcode-select --install`
- **Debian or Ubuntu:** `sudo apt install build-essential pkg-config libasound2-dev libfontconfig1-dev`
- **Fedora:** `sudo dnf install gcc gcc-c++ make pkgconf-pkg-config alsa-lib-devel fontconfig-devel`
- **Windows:** Install the **Desktop development with C++** workload in
  [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/).

```sh
git clone https://github.com/LimbatusDev/toa-player.git
cd toa-player
cargo run
```

## Check your changes

Run commands from the repository root. Plain `cargo test` selects the desktop
package. Use `-p toa-core` to run the core tests. Playback tests use simulated
audio, so you can run them without an audio device or music files.

| Task | Command |
| --- | --- |
| Check the workspace and compile the Slint UI | `make check` |
| Format Rust code | `make format` |
| Check formatting without editing files | `cargo fmt --all --check` |
| Run Clippy on all targets | `make lint` |
| Test playback, queue and library logic | `cargo test -p toa-core` |
| Test adapters, database upgrades and session restoration | `cargo test -p toa --bin toa` |
| Build the workspace in release mode | `make build` |

See the [Makefile](../Makefile) for the equivalent Cargo commands. To compare
catalog operations, software rendering, podcast subscriptions, queue saves
and playlist edits, run the manual timings on the same machine, one at a time:

```sh
cargo test -p toa --bin toa --locked -- timings --ignored --nocapture --test-threads=1
cargo test --release -p toa --bin toa --locked -- timings --ignored --nocapture --test-threads=1
```

## Project structure

| Location | What you'll find |
| --- | --- |
| [`ui/`](../ui/) | [Main window](../ui/app.slint), components, views and [translations](../ui/translations/) |
| [`crates/toa-core/`](../crates/toa-core/) | Playback, queue, library, history, session management and ports |
| [`src/adapters/`](../src/adapters/) | Desktop and media controls, audio output, file discovery, metadata and SQLite storage |
| [`src/main.rs`](../src/main.rs) | Startup and connections between the core and adapters |
| [`assets/`](../assets/) | Branding and integration icons |
| [`packaging/`](../packaging/) | Linux package metadata, macOS bundle settings and packaging scripts |

## How playback works

Toa uses a hexagonal architecture. Keep `toa-core` dependency-free. The desktop
app connects the core to its adapters in [`src/main.rs`](../src/main.rs).

1. Slint and system media keys send the same commands through `PlayerControls`.
2. A worker owns `Player`, which coordinates scans, playback, history and
   session storage. `SourceRegistry` connects local files and music catalogs.
   `PlaybackResolver` locates tracks and `AudioOutput` plays them.
3. `MusicStore` persists changes in SQLite. `NowPlaying` sends updates to
   desktop controls and integrations.
4. The worker sends immutable snapshots to Slint. Queue and library tracks
   are shared across timer updates.

Only the playback timer calls `tick()` to handle track completion. Read
`status()` to inspect playback without advancing the queue. Scans, search
indexing, lyrics and playback observers run separately.

## Add a provider

The default build discovers local music, reads embedded tags and artwork and
looks for `.lrc` files beside songs. Register providers in `src/main.rs`.

### Music catalogs

Implement [`CatalogProvider` and `PlaybackResolver`](../crates/toa-core/src/ports/outbound/library.rs).
Give each server or account a stable `SourceId` and register it with
[`SourceRegistry::register`](../crates/toa-core/src/application/sources.rs).
Use `register_parts` for separate catalog and lookup adapters.

- **Identity:** `TrackId::Remote` combines the source ID and a stable item key.
  Keep credentials, stream URLs and temporary cache paths out of both IDs.
  The [mixed-queue test](../src/tests.rs) covers two servers with overlapping IDs.
- **Sync:** Mark a snapshot complete only after fetching every page. A
  complete snapshot removes missing tracks for that source. For paginated
  or blocking reads, implement `catalog_with_context`. Check
  `ScanContext::should_stop` between pages and bound I/O with `remaining()`.
  Toa discards late results. A blocked call prevents another sync of the
  same instance until it returns.
- **Playback:** The optional `prepare_catalog` hook runs on the same worker
  after validation and deduplication. Stage files there so `resolve` can
  return cached paths promptly.
- **Lifecycle:** `Player::register_catalog` adds an instance at runtime and
  can restore a removed ID. Supply its adapter at startup to restore settings.
  **Settings → Sources** controls the sync timeout (default 120 seconds).
  Disabling a catalog keeps cached listings. Removing a disabled catalog
  drops its listing and retains queue, playlist and favorite references.

### Tags, artwork and lyrics

Add a reader to the appropriate [chain](../crates/toa-core/src/ports/outbound/enrichment.rs).
Earlier nonempty fields take priority. A tagged title can replace a filename
fallback. For configurable tag or artwork readers, override `revision()` and
include the adapter version and non-secret options with `cache_revision`.
Online lyrics require explicit consent via `allow_network()` and receive
tagged song information only after local providers miss.

### Listening history

Implement the [scrobbling protocol](../src/adapters/outbound/integrations/provider.rs)
and add `Registration::scrobbler::<MyService>()` to the
[registry](../src/adapters/outbound/integrations/mod.rs). For a second account,
use `Registration::account` with a unique ID and title. The ID scopes both
keyring entries and pending listens in `integrations.sqlite3`. Toa discards
pending listens without a linked account or with pending credential cleanup
during upgrades. Descriptors drive the setup form. Add localized labels to
[`ui/settings.slint`](../ui/settings.slint) and the translation catalog.

### Audio output

Implement [`AudioOutput`](../crates/toa-core/src/ports/outbound/playback.rs)
and declare supported features in `AudioCapabilities`. A failed open must
leave the active stream playing. Connect device discovery and optional
spectrum frames in `src/main.rs`.

## Packaging

Use `make package` to build all formats for the current OS and CPU architecture,
or choose a single target below. Packages use the version in
[`Cargo.toml`](../Cargo.toml) and go into `dist/`.

| Command | Output | Additional tools |
| --- | --- | --- |
| `make deb` | Debian / Ubuntu `.deb` | `dpkg`, `binutils` |
| `make rpm` | Fedora / openSUSE `.rpm` | `rpmbuild` (`rpm-build` on Fedora, `rpm` on Debian) |
| `make appimage` | Linux `.AppImage` | [appimagetool](https://github.com/AppImage/appimagetool/releases) on `PATH` and `rsvg-convert` (`librsvg2-bin` on Debian, `librsvg2-tools` on Fedora) |
| `make app` | `Toa.app` | macOS system tools |
| `make dmg` | `.dmg` with `Toa.app` and an Applications shortcut | macOS system tools |

Build on the oldest Linux distribution you plan to support. The AppImage
uses the host's glibc, ALSA, Fontconfig and display server. Docker supplies
the XKB and X11/XCB bridge libraries from Ubuntu 22.04 with their license
notices. `appimagetool` downloads its runtime during packaging.
Run `sh packaging/verify-appimage.sh "$PWD"/dist/Toa-*-$(uname -m).AppImage`
to check that Toa opens a window on a clean Ubuntu 22.04 X11 desktop.

[Desktop CI](../.github/workflows/ci.yml) builds the DEB and RPM on Ubuntu 24.04
in parallel with the Windows, Ubuntu and Fedora tests. Windows runs Clippy
separately from its tests and executable build. Both Linux packages use the
same release binary and third-party notices. CI installs the DEB on Ubuntu
and the RPM in a clean Fedora 44 container, then checks the version,
architecture, license, executable, shared libraries, desktop entry, MIME
associations and icon.

Local `make app` and `make dmg` builds use ad hoc signing. The release
workflow signs both `Toa.app` and its disk image with Developer ID Application,
notarizes the DMG and staples the ticket before computing its checksum.

### Third-party notices

After changing dependencies, run `make notices` and commit the updated
[`THIRD-PARTY-NOTICES`](../THIRD-PARTY-NOTICES). Desktop CI and manual Linux
packaging reuse the committed file when its contents, generator inputs and
Cargo version match a verification on `main`. Otherwise they regenerate it
and fail if it differs from the committed copy. Local Linux builds and tagged
releases always regenerate the notices before packaging.

The generator needs Python 3.11+ and `cargo-about` 0.9.3. On Linux, the script
can download the tool and verify its SHA-256 digest. To install it manually:

```sh
cargo install --locked cargo-about --version 0.9.3
```

The generator checks Cargo's locked runtime dependencies for each desktop
target and includes separate copyright and notice files. Review new licenses,
native components and changes to the AppImage runtime separately. Distribute
the corresponding source alongside release binaries.

### GitHub Actions and releases

Run [Package Toa](../.github/workflows/package.yml) on `main` for Linux DEB/RPM
and Windows installer and ZIP artifacts. Select `windows_only` to skip Linux.
Only tagged releases use a macOS runner.

On Windows, run `./packaging/windows/package.ps1 -Arch x64` or use `-Arch arm64`
from PowerShell 7 with Rustup, the Windows SDK, MSVC tools for the target
CPU and Inno Setup 6.7 installed. The per-user installer and ZIP include
the same unsigned executable, license and third-party notices.

#### Package Toa Player for the Microsoft Store

After a Windows release, **Distribute desktop packages** runs
[Microsoft Store MSIX](../.github/workflows/msix.yml). To rebuild just the
bundle, run **Microsoft Store MSIX** on `main` with a published version
(e.g. `0.1.2`) or leave it blank for the latest release. Pull requests changing
the MSIX workflow, scripts or icon test the same process against the latest
published ZIPs. These checks exercise packaging, not unreleased Rust code.

To reproduce locally on x64 Windows with PowerShell 7.4+, the Windows SDK
and GitHub CLI, start at the repository root with an empty `dist` directory.

```powershell
$version = '0.1.2'
gh release download "v$version" --dir dist --pattern SHA256SUMS --pattern "Toa-$version-windows-*.zip"
./packaging/windows/msix/package.ps1 -Version $version
```

The script verifies the release hashes, PE architectures and executable
versions, then uses MakeAppx to pack and verify one x64/ARM64 bundle.
The Store requires a positive major and reserves the last field, so
`M.m.p` maps to `(M+1).m.p.0` (e.g. `0.1.2` becomes `1.1.2.0`).
The executable keeps its original version.

Download `Toa-<version>-windows.msixbundle` from the Actions run for manual
upload to [Toa Player in Partner Center](https://partner.microsoft.com/en-US/dashboard/products/9NHTNNFH66LM/overview).
The manifest matches the reserved identity `Limbatus.ToaPlayer`.
The existing Win32 desktop executable uses `runFullTrust` to run at the
signed-in user's privileges and play music from user-selected folders.
The Store signs the bundle during publication. This unsigned artifact is
for submission only. No Store credentials, automatic submission or changes
to GitHub release assets are involved.

#### Set up Apple signing

Restrict the `macos-signing` environment to `v*` tags. In Keychain Access,
under **My Certificates**, export the **Developer ID Application** identity
with its private key as a password-protected `.p12` outside the repository.
With `gh` authenticated, run this locally:

```sh
bash packaging/macos/configure.sh /path/to/Developer-ID-Application.p12
```

Enter the export password (`DEVELOPER_ID_CERTIFICATE_PASSWORD`), `APPLE_ID`,
`APPLE_TEAM_ID` and an [app-specific password](https://account.apple.com/)
for notarization (`APP_PASSWORD`). The script encodes and uploads the file as
`DEVELOPER_ID_CERTIFICATE_P12`. Keep the private key and passwords out of Git.

#### Publish a version

Update the workspace version in `Cargo.toml`, refresh `Cargo.lock` and
`THIRD-PARTY-NOTICES`, and add an entry to the [changelog](../CHANGELOG.md).
Use that entry and download instructions as the message of an
annotated `vMAJOR.MINOR.PATCH` tag matching the workspace version. After CI
passes, push the tag. [Release](../.github/workflows/release.yml) checks the
version and presence of all five Apple secrets on Ubuntu before starting
the builders. It uses the tag message as release notes.

| Platform | Packages |
| --- | --- |
| Linux x86_64 | `.deb` (amd64), `.rpm` (x86_64), `x86_64.AppImage` |
| Linux ARM64 | `.deb` (arm64), `.rpm` (aarch64), `aarch64.AppImage` |
| macOS Apple Silicon | `Toa-<version>-arm64.dmg` |
| Windows x64 and ARM64 | `Toa-<version>-windows-<arch>-setup.exe` and `Toa-<version>-windows-<arch>.zip` |

All five builds must succeed before the workflow publishes the eleven files
and one `SHA256SUMS` in a GitHub release. If a build fails, rerun only the
failed jobs to reuse successful builds.

After publication, [Distribute desktop packages](../.github/workflows/distribute.yml)
runs from `main`. It verifies the downloads against `SHA256SUMS`.
To retry without rebuilding, run it manually on `main` for the latest release.

Restrict the publishing environments to `main`:

- `aur`: `AUR_SSH_PRIVATE_KEY` belongs to a maintainer of
  [toa-player-bin](https://aur.archlinux.org/packages/toa-player-bin).
  Verify changes to `packaging/aur/known_hosts` against the
  [AUR's published SSH fingerprints](https://aur.archlinux.org/).
- `homebrew`: `HOMEBREW_TAP_SSH_KEY` is a write deploy key for
  [ragnarok22/homebrew-tap](https://github.com/ragnarok22/homebrew-tap).
  The first release with an ARM64 DMG creates `Casks/toa.rb` and its README
  entry. Linux-only releases skip Homebrew.
- `scoop`: `SCOOP_BUCKET_SSH_KEY` is a write deploy key for
  [LimbatusDev/scoop-bucket](https://github.com/LimbatusDev/scoop-bucket).
  The publisher updates `bucket/toa.json` with the verified x64 and ARM64 ZIPs.
- `winget`: `WINGET_CREATE_GITHUB_TOKEN` lets Microsoft's WinGetCreate open
  a pull request for `Limbatus.Toa` in `microsoft/winget-pkgs`. Create a
  [classic token with `public_repo` only](https://github.com/microsoft/winget-create/blob/main/doc/token.md)
  and enter it at the prompt:

  ```sh
  gh secret set WINGET_CREATE_GITHUB_TOKEN --env winget --repo LimbatusDev/toa-player
  ```

Without the token the workflow saves the manifests in the `windows-manifests`
artifact and skips submission. For manual review, extract the artifact and
run `winget validate --manifest .\winget` on Windows. Check the first pull
request for Microsoft's contributor agreement and validation results. WinGet
review is independent of Microsoft Store certification.
