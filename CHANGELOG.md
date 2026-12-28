# Changelog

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

[0.1.1]: https://github.com/LimbatusDev/toa-player/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/LimbatusDev/toa-player/releases/tag/v0.1.0
