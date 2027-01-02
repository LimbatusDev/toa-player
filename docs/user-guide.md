# Using Toa

[Add music](#add-music) · [Podcasts](#listen-to-podcasts) ·
[Keyboard shortcuts](#keyboard-shortcuts) · [Linux desktop tips](#linux-desktop-tips) ·
[Accessibility](../ACCESSIBILITY.md)

## Install on Linux

Open the [latest release](https://github.com/LimbatusDev/toa-player/releases/latest)
and look under **Assets**. Choose the row for your processor and the column
for your preferred package.

| Processor | Ubuntu | Fedora | AppImage |
| --- | --- | --- | --- |
| Intel or AMD, 64-bit | `amd64.deb` | `x86_64.rpm` | `x86_64.AppImage` |
| ARM, 64-bit | `arm64.deb` | `aarch64.rpm` | `aarch64.AppImage` |

If you're unsure, run `uname -m` in a terminal. `x86_64` means Intel or
AMD and `aarch64` means 64-bit ARM.

Open the `.deb` or `.rpm` with your software installer. For an AppImage,
open the file's **Properties**, allow it to run as a program under
**Permissions**, then double-click it. You can also use `chmod +x` followed
by the AppImage filename to make it executable.

<details>
<summary>Verify a download before installing</summary>

Save `SHA256SUMS` in the same folder as the package and run this command
there. Check that the filename is followed by `OK`.

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

</details>

### Arch Linux

The [toa-player-bin package in the AUR](https://aur.archlinux.org/packages/toa-player-bin)
uses Toa's release binaries for x86_64 and aarch64. With an AUR helper, run
`yay -S toa-player-bin` or `paru -S toa-player-bin`. The package named `toa`
belongs to a different player. Both install `/usr/bin/toa`, so they cannot
be installed together.

To install manually, install `base-devel` and `git`, then run as your regular user:

```sh
git clone https://aur.archlinux.org/toa-player-bin.git
cd toa-player-bin
less PKGBUILD
makepkg -si
```

## Install on Windows

Under **Settings → System → About**, check **System type**. For a release
with Windows downloads, choose `x64` for Intel or AMD and `arm64` for ARM
from the [official release assets](https://github.com/LimbatusDev/toa-player/releases/latest).

- Run `Toa-<version>-windows-<arch>-setup.exe` to install Toa for your
  Windows account and add a Start menu shortcut.
- Or extract the entire `.zip` and run `toa.exe`. The ZIP needs no installer.
  Both versions store your library and settings in your user profile.

The Windows files are unsigned. SmartScreen may warn about an unknown
publisher. To check a download, run `Get-FileHash .\<filename> -Algorithm SHA256`
in PowerShell, replacing `<filename>` with the file you downloaded. Compare
the result with its entry in the release's `SHA256SUMS`. A checksum verifies
the file against that list; it does not authenticate the publisher.

Once `toa.json` is available in the [Limbatus Scoop bucket](https://github.com/LimbatusDev/scoop-bucket),
you can install the ZIP with Scoop:

```powershell
scoop bucket add limbatus https://github.com/LimbatusDev/scoop-bucket
scoop install limbatus/toa
```

After Microsoft accepts the package into the WinGet community repository,
use `winget install --id Limbatus.Toa --exact --source winget` for the installer.

## Add music

Choose a folder during setup or go to **Settings → Sources → Add folder**.
Toa leaves your files in place and watches the folder for new, changed or
deleted songs. It checks saved folders again at startup.

- **Play a file once:** After setup, drop files or folders onto Toa. You can
  also press **Ctrl+O** to open files or **Ctrl+Shift+O** to open a folder.
  On macOS, use **Command** in place of **Ctrl**.
- **Find missing songs:** Open **Settings → Sources** and choose **Rescan**.
  **Cancel** stops the current scan and clears queued scans. Changes from
  completed scans stay in your library.
- **Rename a file:** On Linux and macOS, Toa keeps favorites, playlists,
  history and queue entries when it recognizes a renamed file in a watched
  folder. After an upgrade, let the first scan finish before renaming files.
  Toa keeps copies and ambiguous matches separate.

Toa plays MP3, FLAC, WAV, M4A/AAC, Ogg Vorbis and Opus. Ogg Opus files work
with either the `.opus` or `.ogg` extension.

## Back up or move your library

In **Settings → Sources**, choose **Back up library** and save the
`.toa-backup` file. It includes the catalog, folder paths, playlists, favorites,
followed artists and listening history. **Copy your audio files separately**,
keeping filenames and subfolders intact. The backup is unencrypted. Keep it
private and only restore files you trust.

Choose **Restore library** on the welcome screen or in **Settings → Sources**.
Review the counts before choosing **Replace library**. This replaces the
current library and clears the playback queue. Your accounts, podcast
subscriptions and history recording preference stay on this computer.

If music has moved, choose **Reconnect** beside the old folder and select its
new location. Do this before adding the new folder as a separate source.
If you moved a podcast download folder with it, Toa updates its location
and keeps episode progress on this computer. Choose **Rescan** to refresh
tags and artwork.

## Find and select songs

Use **Search** to find a song, album or artist as you type. In **Library**:

- **Songs** lets you sort and filter by title, artist, album, duration
  (`m:ss`), year or genre. Select the arrow to reverse the order. Filters
  ignore case and accents.
- **Folders** shows filenames even when a song has no tags. Choose **Up** to
  return to the parent folder.

Click a song to play it. Ctrl-click (Command-click on macOS) to select
individual songs or Shift-click to select a range. Right-click the selection
to play it, queue it, add it to a playlist or update favorites. For one song,
**Properties** shows its tags and path. **Show in folder** opens its location.

## Discover music in your library

**Listen** shows up to 20 local songs in each section. Select **See all** to
expand a section. Click a song’s cover to start playing the section from that
song, or choose **+** to add just that song to the queue.

- **Recently Added** lists the newest additions first, even before your first
  play. Rescanning a folder keeps the original dates.
- **Rediscover** rotates daily among songs you’ve played at least three times
  and haven’t played in the last 14 days.
- **Haven’t Played in a While** lists songs by their last play, oldest first.
  A single recorded play is enough.

These selections work offline. The last two sections appear when there are
matching plays in your listening history. Podcast plays don’t count.

## Find something you played

Open **Listen → Listening history** to see each play, including repeats, grouped
by local start date. Filter by song, artist or both. Enter dates as `YYYY-MM-DD`;
both dates are included. Use **Play** or **+** to listen again or add a result
to the queue. Listening time excludes pauses and sections skipped by seeking.

Recording is on by default and works offline. Turn off **Record listening
history** to keep new plays out of history, statistics, **Played recently**
and discovery. Turning it back on starts with the next play. **Clear history**
asks for confirmation and removes recorded plays and the selections based on
them. It keeps **Recently Added**, your music files, favorites and playlists.

## See your listening statistics

Open **Listen → Statistics** to see your listening time in minutes, total
plays, top ten artists and top ten songs. Scroll or press Page Down and Page
Up to see the full rankings. Choose **Yearly recap** and use the arrows beside
the year to browse earlier years. **All time** includes your entire recorded
history, even songs you’ve removed from the library.

Each recorded song start counts as one play, including repeats. A play belongs
to the year it started in local time. Toa adds up actual listening time before
showing whole minutes. Pauses, skipped sections and podcast episodes don’t add
time. Songs without an artist tag still count toward the total and song ranking.

Toa calculates statistics on this device, even offline. **Clear history**
also clears your statistics.

## Manage the queue and favorites

Choose **Play next** to put a song first in line or **Add to queue** to put
it last. Click the current song to open **Now playing → Queue**, where you
can reorder or remove upcoming songs. Drag the wave to seek.

Choose **Start radio** next to **Up next** to add up to 20 local songs after
the songs already in your queue. Toa matches the current song’s genre or
artist and favors nearby release years. It skips songs already in the queue
and podcast downloads, even in watched music folders. Radio works offline
and leaves playback alone.

Use the heart to save the current song to **Favorites**. Choose **Follow** on
an artist's page to find them under **Favorites → Artists**.

Toa saves your library, queue and playback position locally. Turn on
**Settings → Playback → Resume where you left off** and press **Play** when
you reopen Toa.

## Create and share playlists

1. Open **Playlists → New playlist**, enter a name and choose **Create**.
2. Choose **Add song** for the current track or **Add queue** for the whole
   queue, including repeated songs.
3. Right-click a song and choose **Move up** or **Move down** to reorder it.
   Select a song to start playing there.

Use the playlist menu to rename, export or delete a list. Editing or deleting
a playlist leaves your queue and music files intact.

**Import M3U…** reads local UTF-8 `.m3u` and `.m3u8` files, including extended
playlists. Relative paths start at the playlist folder. Toa skips missing
files, directories, unsupported formats and streaming URLs. An existing list
with the same name stays intact.

**Export M3U…** writes UTF-8. Files inside the destination folder use relative
paths. Other files use absolute paths, which may include your username.
Check the file before sharing it.

### Smart playlists

Choose **Playlists → New smart playlist**, enter a name and set one or more
rules. A song must match every rule you set. Leave unused fields blank.

- **90s Rock:** Enter `Rock` under **Genre is**, `1990` under **From year**
  and `1999` under **To year**. Both years are included. Genre matches the
  whole tag, ignoring case and accents.
- **Never Played:** Turn on **Never played**. Only recorded music plays
  count. Clearing history makes these songs eligible again.
- **Favorites from Last Month:** Turn on **Added to favorites last month**.
  This includes only current favorites marked during the previous calendar
  month in your local time. Older favorites without a saved date qualify for
  **In favorites** alone.

Choose **Edit rules** to rename the list or change its rules. Toa updates
matches as your library, favorites, listening history and calendar change.
**Play**, **Add to queue** and **Export M3U…** use the current matches.
Later changes leave the queue, exported files and manual playlists intact.

## Follow synchronized lyrics

Open **Now playing → Lyrics**. Toa highlights the current line. Select a line
to jump to that part of the song.

- **Use a local file:** Save a UTF-8 `.lrc` file beside the song with the
  same base name, such as `Río.lrc` and `Río.flac`. Toa supports multiple
  timestamps per line and a global offset in milliseconds.
- **Look up missing lyrics:** Choose **Search lyrics online**. Toa sends the
  title and artist tags to LRCLIB, along with the album and duration if
  available. It saves synchronized results beside local songs when possible
  and preserves existing `.lrc` and `.LRC` files.

## Listen to podcasts

Open **Podcasts → Add podcast**. Search iTunes or paste an HTTPS feed URL,
then choose **Subscribe**. Unlock your system keyring if prompted. Toa uses
it to protect subscription links. On Linux this requires Secret Service.

Choose **Download** on an episode to listen offline. Toa remembers where you
stopped, including when you play an episode from **History** or add it to a
Toa playlist from the queue. Podcast entries stay private when played from
that list. M3U files only carry paths, so imported entries play as music.
Unsubscribing leaves downloaded files on your computer.

Toa checks for new episodes hourly while running. To check only when you
choose **Refresh**, set **Settings → Podcasts → Check for new episodes** to
**Manual**.

## Adjust the sound

Open **Settings → Playback** to change these options:

- **Audio output:** Select a device. The list refreshes every three seconds
  while open. If a device disappears, reconnect it or choose another output.
- **Crossfade between songs:** Leave it off for gapless playback or choose
  how long local songs should overlap. Toa preserves silence in the recording.
- **Normalize volume:** Toa uses ReplayGain track tags first, then album tags.
  The matching peak limits how much Toa boosts the sound. Songs without tags
  play at the selected volume.

For local files, **Settings → Equalizer** offers presets and individual
frequency controls. **Now playing → Spectrum** shows 64 bands from 20 Hz to
20 kHz after sound adjustments. Analysis runs locally and stops when you
pause, mute Toa, minimize the window or leave the spectrum.

## Change the language and appearance

Choose English or Spanish in **Settings → General → Language**. Toa applies
your choice immediately and remembers it. In **Settings → Appearance**, choose
a theme, palette and accent color. Set **Animations** to **Normal**, **Fast**
or **Off**. If your desktop reports a preference for reduced motion, Toa
skips animations and remembers the speed you chose.

Use the diagonal arrow in the player to switch between the full window and
the mini player. Toa opens in the full window and remembers its size and
display mode. Each player has its own saved position. On Wayland the desktop
chooses where windows appear; see [Linux desktop tips](#linux-desktop-tips)
for pinning the mini player.

## Listen offline

Turn on **Offline mode** during setup or in **Settings → General** to pause
internet requests and Discord activity. Local music and downloaded episodes
remain available. Plays during offline mode stay off your connected accounts.

On Linux, **Settings → Shortcuts → Desktop controls (MPRIS)** separately
controls whether apps in your desktop session can see what's playing.
Read the [privacy notice](../PRIVACY.md) ([Español](../PRIVACY.es.md)) or
open **About Toa → Privacy** for details.

## Connect music services

All three services start disconnected. Choose **Set up** during the last
welcome step or in **Settings → Integrations**. Toa shares songs only when
they have title and artist tags. Audio, file paths and local artwork stay
on your device.

- **Last.fm:** [Register an API account](https://www.last.fm/api/account/create).
  Enter the API key and shared secret, choose **Connect**, authorize Toa in
  your browser and choose **Confirm access** in Toa.
- **ListenBrainz:** Paste the user token from your
  [ListenBrainz settings](https://listenbrainz.org/settings/) and choose **Connect**.
- **Discord Rich Presence:** Create an application named Toa in the
  [Discord developer portal](https://discord.com/developers/applications).
  Enter the application ID in Toa. You can upload the Toa icon as an asset
  named `toa`. Run Discord on your desktop and allow activity sharing. Toa
  shows the song, artist, album and progress, marks pauses and clears the
  activity when you stop playback or quit.

Last.fm and ListenBrainz receive the current song and a listen after half
the track or four minutes of playback, whichever comes first. Pauses and
seeking ahead don't count. Last.fm also requires tracks longer than 30 seconds.
If the duration is unknown, Toa waits four minutes.

Toa keeps credentials in your system keyring and retries pending listens
after temporary outages and on restart. **Disconnect** stops sharing and
clears pending listens for that account. If the keyring is locked, unlock it
and retry **Disconnect** or restart Toa. The service keeps the history it
already received. A request already sent can still finish.

## Keyboard shortcuts

Use **Command** instead of **Ctrl** on macOS. Playback shortcuts work when
you're outside a text field.

| Action | Keys |
| --- | --- |
| Play or pause | Space |
| Seek back or forward five seconds | ← / → |
| Previous or next song | Ctrl+← / Ctrl+→ |
| Raise or lower volume | ↑ / ↓ |
| Mute or restore volume | M |
| Focus search | Ctrl+F |
| Open files or a folder | Ctrl+O / Ctrl+Shift+O |
| Show lyrics | Ctrl+L |
| Switch between mini and full player | Ctrl+Shift+M |
| Open settings | Ctrl+, |
| Move between controls | Tab / Shift+Tab |
| Activate a focused button | Enter |
| Close a menu, clear a selection or go back | Esc |

## Linux desktop tips

**Open files from the desktop.** Choose **Open With → Toa** in Nautilus or
Dolphin, or set Toa as the default player. From a terminal, use
`toa -- "first song.flac" second.mp3`. With a session bus, the running player
opens the files in order. Without it, a second launch exits to protect the
open library.

**Keep the mini player on top.** On Wayland, right-click the mini player and
choose **Always on Top** if your desktop offers it. The setting may persist
in full view. For automatic pinning in mini view only, enable **Settings →
General → Use XWayland** and restart Toa. This option requires an X display.

**Use the system tray.** Your desktop needs StatusNotifierItem support.
Without a tray, `toa --hidden` opens a visible window and closing it quits
Toa. If the tray disappears while Toa is hidden, the window reopens. Turning
off **Media keys** keeps tray controls available.

**Troubleshoot display problems.** Toa prefers Wayland on Ubuntu and Fedora
and falls back to X11 when available. In virtual machines with only VirtIO
graphics, Toa uses software rendering to avoid a Mesa Vulkan crash. To try
software rendering manually, run `SLINT_BACKEND=winit-software toa`.
