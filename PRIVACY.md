# Privacy in Toa

You can listen to local music without creating an account. Toa has no analytics, advertising or automatic crash reports. It reads your files locally. It does not upload your audio, file paths or local artwork to music services.

## Offline mode

Settings → General → Offline mode pauses Toa's internet requests, external web links and Discord activity. You can still search your library, read local lyrics and play downloaded episodes. The setting persists after restart. A request already sent may finish. Downloads are cancelled at the next transfer check.

Toa does not queue offline listening for later submission. If you go online during a private play, sharing resumes with the next track. Earlier pending listens may be retried. Local desktop controls, system keyrings and access to mounted folders are separate. A network drive or another application can still use the network.

## Local listening history

By default, Toa saves each play in `music.sqlite3`, including the track identifier or path, title, artist, start time and time listened. Toa calculates statistics and yearly recaps from this log on your device, even offline. It never uploads the log or your statistics.

Go to **Listen → Listening history** to turn recording off or clear the log, statistics and recently played albums. Turning recording off keeps earlier plays. Turning it back on starts with the next play. These controls leave your queue, episode progress and optional sharing settings unchanged.

## Optional sharing

Last.fm, ListenBrainz and Discord start disconnected. You can connect each one separately during setup or in Settings → Integrations. Only songs with title and artist tags qualify. Episodes played from Podcasts are excluded. A tagged audio file opened separately is treated as music.

- Last.fm receives the current song, artist, album and duration when available, and the time of qualifying listens. Your profile settings affect visibility. Authorization opens Last.fm in your browser. https://www.last.fm/legal/privacy
- ListenBrainz receives similar data and the Toa version. Your listening history can appear in public data downloads under CC0. https://listenbrainz.org/login/
- Discord receives the title, artist, album, playback progress and pause status through the Discord desktop client. Other people may see this activity depending on your Discord settings. https://discord.com/privacy

Account secrets are stored in your system keyring. Toa stores account names, the Discord application ID and pending listens in integrations.sqlite3. Failed submissions may retry after restarting. Disconnecting stops sharing and clears pending listens for that account. Unlock the keyring if prompted to finish removing credentials. Disconnecting does not delete data already held by the service. Use the provider's account controls to manage that history or revoke access.

## Lyrics and podcasts

When you request online lyrics, LRCLIB receives title and artist, plus album and duration if available. Toa may save synchronized lyrics beside your song as an .lrc file. https://lrclib.net/

Podcast browsing is enabled by default. Searching the iTunes directory sends your query to Apple; filtering episodes in a subscription stays local. Viewing results or episodes may fetch artwork. Subscribing contacts the feed provider and checks for updates hourly by default while Toa runs. Set Settings → Podcasts → Check for new episodes to Manual, or disable podcasts. Downloading audio contacts the episode host. These requests can involve redirects and third-party servers. Servers can see your IP address and Toa's version. https://www.apple.com/legal/privacy/

Only use trusted HTTPS links. Private subscription URLs can grant access to paid content. Toa encrypts stored feed, audio and artwork URLs, episode identifiers, descriptions and HTTP validators using a key from the system keyring. Existing subscriptions migrate when the keyring is available. Losing the key prevents access to those records. Older backups may contain plaintext links. Keep links, backups and logs private. Unsubscribing removes subscription records, not downloaded audio or cached artwork.

## Local data and Linux desktop controls

**Settings → Sources → Back up library** saves an unencrypted file with your catalog, file paths, playlists, favorites, followed artists and listening history, including podcast plays. It excludes audio files, subscriptions and account credentials. Keep backups private and restore only files you trust.

The library, file paths, playlists, playback history, preferences, episode progress and caches stay on your device. These files and downloaded media are not encrypted by Toa. On Linux, Toa uses the XDG data and configuration directories (normally ~/.local/share/toa and ~/.config/toa). Downloads default to Podcasts in your music or home folder. To reset Toa, disconnect accounts, quit the app and remove its profile directories. Remove any downloads and saved lyrics separately.

Linux desktop controls (MPRIS) are on by default. Apps on your desktop session can read titles, artists, albums, playback position, duration and the local cover path, and control playback. To stop publishing, turn off Desktop controls (MPRIS) in Settings → Shortcuts. Disabling media keys alone only ignores playback commands.

The project, release and account links open in your default browser. Each external service applies its own privacy policy.
