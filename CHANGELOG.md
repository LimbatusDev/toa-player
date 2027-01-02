# Changelog

## [0.2.0] - 2027-01-02

**Upgrading from 0.1.2:** Toa updates `music.sqlite3` the first time you open
0.2.0. Earlier versions cannot read the updated database. If you might switch
back, quit Toa and back up its data folder before upgrading (`~/.local/share/toa`
by default on Linux).

### Added

- Search your listening history by song, artist and date. Toa records plays
  on this device by default. Turn off recording or clear your history under
  **Listen → Listening history**.
- See your listening time, play count, top artists and top songs in
  **Listen → Statistics**. Choose **Yearly recap** to explore a single year.
- Create smart playlists that update automatically based on genre, release
  year, listening history and favorites.
- Find music in your library with **Recently Added**, **Rediscover** and
  **Haven’t Played in a While**.
- Choose **Start radio** in **Now playing** to add up to 20 similar songs
  from your library to the queue, even offline.
- Back up and restore your library or reconnect folders after moving them.
  Backups are unencrypted and include playlists, favorites and listening
  history. Copy your audio files separately.
- On macOS, use the native **Window** menu to manage Toa’s windows.
  The menu title follows your language setting.

### Changed

- Toa calculates listening statistics in the background so you can keep
  using playback controls while rankings load.
- Clearing history or turning off recording now takes effect across open
  instances of Toa.

### Fixed

- Fixed early cutoffs and fades on some MP3 and AAC tracks.
- Queued podcast episodes resume at the saved position when you skip ahead
  or let the previous track finish.
- Toa merges duplicate private podcast subscriptions and refreshes search
  results after you unsubscribe.
- Fixed an issue that could send queued plays to the wrong Last.fm or
  ListenBrainz account after you switched accounts.
- The AppImage now includes the X11 and XKB libraries needed to start
  on Ubuntu 22.04.
- On macOS, Toa leaves Control shortcuts to the system. Search and playback
  shortcuts still use Command.

## [0.1.2] - 2026-12-29

### Added

- Search now finds artists, albums, playlists and podcasts alongside songs.

### Changed

- The sidebar now shows an icon next to each section.
- If you have private podcast subscriptions, Toa waits until you open
  **Podcasts** to load them.
- Settings explain which features go offline and what each integration shares.

### Fixed

- The Linux packages now target glibc 2.35 so the AppImage can start on
  Ubuntu 22.04 without a newer system C library.

## [0.1.1] - 2026-12-28

**Upgrading from 0.1.0:** Toa updates `music.sqlite3` the first time you open
0.1.1. Version 0.1.0 cannot read the updated database. If you might switch
back, quit Toa and back up its data folder first (`~/.local/share/toa` by
default on Linux).

If your saved queue contains podcast episodes, remove those entries and add
them again from **Podcasts** after upgrading. Version 0.1.0 saved the file
paths without recording which items came from Podcasts.

### Added

- Choose **Normal**, **Fast** or **Off** in **Settings → Appearance → Animations**.
  Toa respects your desktop's reduced motion setting when available.
- Toa remembers the main window's size and display mode, and saves separate
  positions for the main window and mini player. On Wayland, the desktop
  controls window placement.

### Changed

- Large libraries load faster. Editing the queue reuses existing album
  covers, and renaming a playlist keeps its song list in place.
- Toa now loads podcast lists and checks downloaded files in the background.
- Page transitions are shorter, album covers fade in when ready, and
  decorative animations pause when the window is hidden or minimized.
- The lyrics view explains how to add missing lyrics. Integration settings
  show what each service shares, and **About Toa** has a new document reader
  and an animated river scene.

### Fixed

- Playing a downloaded episode from the music library no longer changes
  its podcast resume position or played status.
- Episodes queued from Podcasts stay out of Last.fm, ListenBrainz and Discord
  after a library rescan or a restart, even when the files have music tags.
- Refreshing or filtering episodes closes outdated menus so an action
  cannot apply to a different episode. Rapid changes to played status are
  saved in order.
- Typing in a text field no longer triggers player shortcuts.

## [0.1.0] - 2026-12-26

First Linux release. Play local music and downloaded podcasts without an
account, browse your library, build playlists and follow synchronized lyrics.
Optional integrations include Last.fm, ListenBrainz and Discord.

[0.2.0]: https://github.com/LimbatusDev/toa-player/compare/v0.1.2...v0.2.0
[0.1.2]: https://github.com/LimbatusDev/toa-player/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/LimbatusDev/toa-player/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/LimbatusDev/toa-player/releases/tag/v0.1.0
