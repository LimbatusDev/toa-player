# Desktop improvements

## Rendering and playback

- [x] Compare FemtoVG-WGPU and software rendering in release builds on the same hardware. See [renderer measurements](#release-renderers).
- [x] [Skip progress updates within one physical pixel](src/adapters/inbound/desktop/rendering.rs). Dragging, commands and track changes bypass the filter.
- [x] Pause the spectrum and About animation when the window is hidden or minimized. Keep the [playback timer](ui/app.slint) running so tracks advance automatically.
- [x] Suspend the welcome river and About scene on hide, minimize and Winit `Occluded` events. Request a fresh playback snapshot on return. Full coverage detection depends on the window system.
- [x] [Load and decode covers in the background](src/adapters/inbound/desktop/artwork.rs). Use thumbnails for small covers and fall back to the full image when necessary.
- [x] Profile cover loading using [real library artwork](#cover-loading) and replayed scroll and track-change requests.
- [x] Compare the development and release profiles using the [manual timings](docs/development.md#check-your-changes), including Slint software rendering.
- [x] Measure the cost of optimizing the development renderer. Enable `opt-level = 2` for `i-slint-renderer-software` only.

## Animations

- [x] [Open Now Playing](ui/views/now-playing.slint) with one entrance. Queue, lyrics and spectrum enter separately on subsequent pane switches.
- [x] Shorten page transitions and [limit staggered entrances](ui/components/motion.slint) to visible items. Keep controls interactive throughout transitions.
- [x] Offer normal, fast and disabled [animations](ui/views/settings-appearance.slint). Give system reduction priority over the saved speed.
- [x] [Crossfade ready covers](ui/components/art.slint) in the player bar, mini player and Now Playing. Ignore superseded loads and clear missing or unreadable covers.

## Windows and compact player

- [x] [Restore the main window](src/adapters/inbound/desktop/window.rs) to its previous size, maximized state or full-screen mode when leaving compact mode.
- [x] [Remember both window frames](src/adapters/inbound/desktop/window/geometry.rs) across launches, fit the available display and recheck on scale changes.
- [x] Toggle compact mode with `Ctrl+Shift+M` (`⌘⇧M` on macOS). Offer an always-on-top setting where supported and the [compositor menu on Wayland](docs/user-guide.md#linux-desktop-tips).
- [x] Allow closing to the system tray when a tray is available. Use the [tray menu](src/adapters/inbound/desktop/tray.rs) to restore the window, control playback or quit.

## Measurements

On an Apple M4 Pro with Rust 1.101.0, `cargo test --timings` reported
0.87 s to build `i-slint-renderer-software` at level 0 and 1.44 s at level 2
(16 codegen units in both runs, dependencies cached). In `group_render_timings`,
switching to Songs with 2,000 tracks and taking a 1280 × 820 software snapshot
went from 67.20 to 24.21 ms; Genres went from 60.86 to 20.49 ms. These are
medians of five switches. This change also applies to the test profile.

### Release renderers

Apple M4 Pro, macOS 27.3, scale 1, 1280 × 820 logical pixels, Slint 1.19.1.
The [desktop example](examples/desktop-profile.rs) drives the real UI with 2,000
synthetic tracks and simulated playback position, without audio or network I/O.
Run `cargo build --release --locked --example desktop-profile` and then
`SLINT_DEBUG_PERFORMANCE=refresh_lazy,console /usr/bin/time -l target/release/examples/desktop-profile femtovg-wgpu play`
on macOS. Substitute `software` and `scroll`, `switch` or `resize` as needed.

| Workload | Renderer confirmed by Slint | Frames | p50 / p95 (ms) | CPU | Peak RSS (MiB) |
| --- | --- | ---: | ---: | ---: | ---: |
| Playhead | FemtoVG-WGPU | 20 | 5.22 / 8.34 | 6.3% | 127.0 |
| Playhead | Software | 20 | 18.56 / 26.56 | 10.1% | 123.4 |
| Scroll | FemtoVG-WGPU | 298 | 4.87 / 7.07 | 32.7% | 128.0 |
| Scroll | Software | 301 | 3.71 / 4.03 | 22.0% | 132.4 |
| Now Playing switches | FemtoVG-WGPU | 269 | 0.58 / 0.96 | 8.2% | 125.3 |
| Now Playing switches | Software | 270 | 4.30 / 4.71 | 20.9% | 132.3 |
| Resize | FemtoVG-WGPU | 302 | 14.97 / 15.90 | 17.7% | 126.0 |
| Resize | Software | 447 | 1.22 / 3.32 | 38.5% | 136.7 |

One process per cell. CPU (user + system time / wall time) and peak RSS include
the two-second warmup. Frame samples cover the next five seconds. For those
percentiles, a temporary local copy of `i-slint-backend-winit` timed
`renderer.render(self.window())` with `Instant` in `WinitWindowAdapter::draw`,
logging elapsed nanoseconds for `DrawOutcome::Success` after “Starting workload”.
This measures host time including submission and surface waits; GPU completion
can be asynchronous. Resize delivered 160 vs 298 size changes. Keep the existing
platform selection: the faster renderer depends on workload and hardware.

### Cover loading

`TOA_PROFILE_DB=/path/to/music.sqlite3 cargo test --release -p toa --bin toa --locked cover_load_timings -- --ignored --nocapture`
reads up to 96 distinct cover pairs in read-only mode. The local library had
31 tracks and eight pairs (646 kB of thumbnails, 6.79 MB of full covers).
Five passes through the production worker and Slint model gave:

| Cold model request | Batches | p50 | p95 |
| --- | ---: | ---: | ---: |
| Four new thumbnails in a row | 10 | 2.22 ms | 3.45 ms |
| One playing cover | 40 | 4.84 ms | 6.19 ms |

Includes worker launch and UI delivery with a 1 ms readiness check. OS file
caches can be warm. These samples exclude painting and GPU upload; the library
is too small to evaluate cache eviction. Keep the existing worker and bounds.

### Playhead

The wave already follows the 250 ms playback timer in both views (40 ms for
the last half second). Raising the rate to 10/30 FPS would increase work.
Replaying 14,400 quarter-second samples of a one-hour track moves the rounded
playhead 480, 1,280 or 2,560 times at those physical window widths. The filter
skips intermediate property writes. Exact endpoints can add one final write.
Short tracks often move more than a pixel per tick; elapsed text and lyrics
still update independently.

The welcome river previously toggled every 2.8 s even while hidden. Software
snapshots 900 ms apart now stay identical under cover and change again on return.
The [visibility tests](src/adapters/inbound/desktop/tests/navigation.rs) also
observe a playback tick while covered and one position refresh on exposure.

### Transitions

Now Playing previously combined two 550 ms entrances (32 + 14 px of rise).
The inner pane now starts settled, removing the second curtain and 14 px of
movement. Eight switches still took 272/271 frames (WGPU/software); median
host times in this run increased to 2.72/7.38 ms. This fixes overlapping
movement; it does not establish a rendering speedup.

With entrances shortened to 240 ms and fades to 180 ms, the same eight
switches drew 120 frames on each renderer. The last staggered item now
settles within 330 ms. Virtualized rows skip the effect entirely. The library
interaction test now focuses and types in search 80 ms into the transition.

Normal, fast and disabled motion use duration factors of 1, 0.5 and 0
(240, 120 and 0 ms for page entrances). Slint handles Windows settings.
Toa checks AppKit on launch and refocus, and reads GNOME or Plasma 6 settings
asynchronously at startup where `gsettings` or `kreadconfig6` is installed.
The spectrum remains a live audio display. A round-trip test verifies the
saved speed survives system reduction and palette changes.

Current artwork previously switched to the empty model row during each load.
The display now keeps the last decoded image while loading and shares it
between tracks with the same cover. A software snapshot test samples the
160 ms fade at 0 and 80 ms, interrupts it with another image and checks the
final color and missing-cover fallback. Recycled library rows stay immediate.

### Window restoration

Previously only the full window size or state survived a mode switch in the
same process. The `window` preference now stores logical sizes and offsets
relative to a display, with separate frames and a main-window display mode.
Startup still defaults to the main window. Wayland controls placement.

A native macOS probe saved and reloaded 960 × 1357 and 480 × 156 frames.
The window manager placed both at the same coordinates, overriding requested
positions. The round-trip test uses distinct positions and simulates a
2560 × 1600 screen at 2×: a 1400 × 900 frame fits at 1280 × 770 with 30 px
of decoration, and the mini player moves from (1200, 950) to (800, 644).
The app's minimum size still applies on smaller displays.
