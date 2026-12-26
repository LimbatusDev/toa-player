# Testing Spotify in Toa

This is an opt-in experiment for an authorized Spotify library. Keep public
packages unconfigured until Spotify has approved the product and distribution.

## Setup for the build owner

1. Register an application for the Web API and Web Playback SDK in the
   [Spotify dashboard](https://developer.spotify.com/dashboard). Add
   `http://127.0.0.1:8000/callback` to its redirect URIs. Toa binds a free
   loopback port at runtime, as allowed for [PKCE](https://developer.spotify.com/personal/documentation/web-api/concepts/redirect_uri).
2. Grant the test account access to the app. Use a Premium account.
3. For local development, put `SPOTIFY_CLIENT_ID=your-public-client-id` in
   `.env` at the repository root and run `cargo run --locked`. Debug builds
   read only that setting at startup. PKCE requires no client secret.
   Keep `.env` out of Git.

For a configured build, set `TOA_SPOTIFY_CLIENT_ID` at build time. This takes
precedence over the runtime variables `TOA_SPOTIFY_CLIENT_ID` and
`SPOTIFY_CLIENT_ID`, which in turn override the development file.
Release builds ignore `.env`.

```sh
cargo run --locked -- --spotify-probe
TOA_SPOTIFY_CLIENT_ID="your-public-client-id" cargo run --locked
```

The first command reports whether a client ID is configured, launches a
hidden system web view and loads Spotify's
official SDK. It exits at the first OAuth token request without opening the
profile or supplying credentials. A pass verifies SDK startup only. Windows
requires WebView2, macOS uses WKWebView. The default WebKitGTK packages on
Linux lack the required encrypted-media support; see [platform tests in
MixMusic](https://github.com/fzn0x/mixmusic/blob/main/docs/architecture/spotify-here.md).
There is no fallback to a different device or external player.

## Account and playback

- The authorization code flow uses PKCE and a random state. The browser sees
  the sign-in page. The system keyring stores a refresh token per client ID.
  Access tokens stay in memory and are passed only to the Spotify SDK page
  and Spotify's API. [Refresh tokens expire after 180 days](https://developer.spotify.com/personal/documentation/web-api/concepts/refresh-tokens).
- The SDK uses `streaming`, `user-read-private` and `user-read-email`;
  `user-modify-playback-state` starts the selected item on Toa's device.
  `user-library-read`, `playlist-read-private` and `playlist-read-collaborative`
  provide read access to the connected library. Spotify may deny access to
  specific playlists. Library results and artwork stay in memory.
- **Disconnect** forgets the local grant. To revoke access at Spotify, use
  [Manage apps](https://www.spotify.com/account/apps/).
- Spotify audio stays in the SDK. Local and Spotify tracks use separate
  queues. Toa does not send Spotify metadata to LRCLIB, Discord or scrobblers.
  The public API supplies no lyrics. Keep lyrics disabled for Spotify unless
  Spotify and the relevant rights holders explicitly authorize their use.

## Release gates

Run these checks on **both** macOS and Windows with a configured build:

- Close Spotify Desktop. Authorize, close the browser, then play a saved
  song. Check audible audio, advancing time, cover, links and track metadata.
  Confirm that only Toa's SDK device receives playback.
- Try a playlist, saved album, search, pagination, pause/resume, seeking,
  volume, next/previous, automatic advance, repeat, shuffle, the compact
  player, tray and supported system media keys.
- Test an unavailable item while playing a local file, network loss, reconnect,
  sleep, minimized and hidden windows, local playback after streaming,
  keyring restoration after restart, token renewal and disconnect. Compare
  idle and playing CPU and memory including the web view subprocesses.
- Verify the [access tier](https://developer.spotify.com/personal/documentation/web-api/concepts/access-tiers),
  [developer policy](https://developer.spotify.com/policy) and [design guidelines](https://developer.spotify.com/personal/documentation/design)
  with Spotify before wider distribution. Personal access is limited to
  the owner and invited users. A public release needs separate approval,
  including review of the local music features alongside Spotify.

Spotify marks in `assets/spotify` are the unmodified black and white RGB
SVGs from Spotify's [logo](https://developer.spotify.com/images/guidelines/design/2024-spotify-full-logo.zip)
and [icon](https://developer.spotify.com/images/guidelines/design/2024-spotify-logo-icon.zip)
packs. They belong to Spotify and are used for attribution.
