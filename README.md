<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/branding/toa-logo.svg">
    <img src="assets/branding/toa-icon.svg" height="88" alt="">
  </picture>
</p>

<h1 align="center">Toa</h1>

<p align="center">
  A desktop player for your local music and podcasts.<br>
  Listen offline without an account.<br>
  <a href="https://toa.limbatus.com/">Website</a> ·
  <a href="https://toa.limbatus.com/#demo">Interactive demo</a> ·
  <a href="https://toa.limbatus.com/#downloads">Downloads</a>
</p>

<p align="center">
  <a href="https://github.com/LimbatusDev/toa-player/releases/latest">
    <img src="https://img.shields.io/github/v/release/LimbatusDev/toa-player?color=1672c4" alt="Latest release">
  </a>
  <a href="https://github.com/LimbatusDev/toa-player/actions/workflows/ci.yml">
    <img src="https://github.com/LimbatusDev/toa-player/actions/workflows/ci.yml/badge.svg?branch=main" alt="Desktop CI status">
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/license-GPL--3.0--only-1672c4" alt="License: GPL-3.0-only">
  </a>
</p>

## Getting started

**[Download Toa for Linux](https://github.com/LimbatusDev/toa-player/releases/latest)**.
Choose `.deb` for Ubuntu, `.rpm` for Fedora or `.AppImage` to run Toa without
installing it. The [Linux installation guide](docs/user-guide.md#install-on-linux)
explains which file to pick and how to open it.

On Arch Linux, install [**`toa-player-bin` from the AUR**](https://aur.archlinux.org/packages/toa-player-bin)
with `yay -S toa-player-bin` or [build the package with `makepkg`](docs/user-guide.md#arch-linux).

On **Apple Silicon**, look for `Toa-<version>-arm64.dmg` in the
[latest release](https://github.com/LimbatusDev/toa-player/releases/latest).
Releases with a DMG are also distributed through the
[Homebrew tap](https://github.com/ragnarok22/homebrew-tap):

```sh
brew install --cask ragnarok22/tap/toa
```

On **Windows**, choose the x64 or ARM64 `-setup.exe` installer or extract
the matching ZIP. Windows downloads are currently unsigned. See the
[Windows guide](docs/user-guide.md#install-on-windows) for verification,
Scoop and WinGet.

If the release has no download for your platform, [build Toa from source](docs/development.md#run-from-source).

### Play your first song

1. Choose your music folder during setup. Toa leaves your files in place.
2. Open **Library → Songs** and select a track to play it.
3. Click the current song to open **Now playing** and see what's next.

To play a single file, drag it onto Toa after setup. Toa plays **MP3, FLAC,
WAV, M4A/AAC, Ogg Vorbis and Opus**.

## Explore Toa

- **[Playlists](docs/user-guide.md#create-and-share-playlists)** — Save your
  queue as a playlist or import one from another player.
- **[Playback](docs/user-guide.md#adjust-the-sound)** — Listen to live albums
  without gaps, fade between songs or tune the equalizer.
- **[Lyrics](docs/user-guide.md#follow-synchronized-lyrics)** — Follow along
  as the song plays and select a line to jump to a verse.
- **[Podcasts](docs/user-guide.md#listen-to-podcasts)** — Download episodes
  for later and pick up where you left off.

Last.fm, ListenBrainz and Discord are optional and start disconnected.
Turn on **Settings → General → Offline mode** to pause internet requests.
Read the [privacy notice](PRIVACY.md) ([Español](PRIVACY.es.md)) for details.

[User guide](docs/user-guide.md) ·
[Changelog](CHANGELOG.md) ·
[Keyboard shortcuts](docs/user-guide.md#keyboard-shortcuts) ·
[Accessibility](ACCESSIBILITY.md) ·
[Report a bug or suggest a feature](https://github.com/LimbatusDev/toa-player/issues/new/choose)

## Development and contributions

Toa uses Rust, Slint for the interface and Rodio for playback. Follow the
[developer guide](docs/development.md) to run Toa locally, explore the
[project structure](docs/development.md#project-structure) and
[test your changes](docs/development.md#check-your-changes).

Code, documentation and translations are welcome. Start with the
[contributing guide](CONTRIBUTING.md) and [Code of Conduct](CODE_OF_CONDUCT.md).
[Report security vulnerabilities privately](SECURITY.md).

## License

Toa and `toa-core` use the [GNU General Public License v3.0 only](LICENSE).
See [third-party notices](THIRD-PARTY-NOTICES) for dependency licenses.
