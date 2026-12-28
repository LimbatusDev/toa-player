# Desktop improvements

## Rendering and playback

- [ ] Compare FemtoVG-WGPU and software rendering in release builds on the same hardware. Record the active renderer, display scale, frame times, CPU usage and memory while playing, scrolling, switching views and resizing the window.
- [ ] Reduce redraws of the progress wave. Start with 10 FPS when only the playhead moves and 30 FPS in Now Playing. Keep dragging responsive and update the playhead immediately after a seek or track change.
- [x] Pause the spectrum and About animation when the window is hidden or minimized. Keep the [playback timer](ui/app.slint) running so tracks advance automatically.
- [ ] Suspend the remaining decorative animations when the window is minimized. Handle fully covered windows and refresh the visible position when the window returns.
- [x] [Load and decode covers in the background](src/adapters/inbound/desktop/artwork.rs). Use thumbnails for small covers and fall back to the full image when necessary.
- [ ] Profile cover loading during scrolling and track changes with a real library.
- [x] Compare the development and release profiles using the [manual timings](docs/development.md#check-your-changes), including Slint software rendering.
- [x] Measure the cost of optimizing the development renderer. Enable `opt-level = 2` for `i-slint-renderer-software` only.

## Animations

- [ ] Remove overlapping entrance animations when opening Now Playing. Animate the queue or lyrics pane separately only when switching panes.
- [ ] Shorten page transitions and limit staggered entrances to visible items. Keep controls interactive throughout transitions.
- [ ] Let users adjust animation speed or turn animations off across the app. Respect the system's reduced-motion preference.
- [ ] Crossfade album covers once the new image is ready. Handle rapid track changes without flashing blank or outdated artwork.

## Windows and compact player

- [x] [Restore the main window](src/adapters/inbound/desktop/window.rs) to its previous size, maximized state or full-screen mode when leaving compact mode.
- [ ] Remember window geometry for each mode across launches. Keep windows on screen when monitors or display scales change.
- [x] Toggle compact mode with `Ctrl+Shift+M` (`⌘⇧M` on macOS). Offer an always-on-top setting where supported and the [compositor menu on Wayland](docs/user-guide.md#linux-desktop-tips).
- [x] Allow closing to the system tray when a tray is available. Use the [tray menu](src/adapters/inbound/desktop/tray.rs) to restore the window, control playback or quit.

## Measurements

On an Apple M4 Pro with Rust 1.101.0, `cargo test --timings` reported
0.87 s to build `i-slint-renderer-software` at level 0 and 1.44 s at level 2
(16 codegen units in both runs, dependencies cached). In `group_render_timings`,
switching to Songs with 2,000 tracks and taking a 1280 × 820 software snapshot
went from 67.20 to 24.21 ms; Genres went from 60.86 to 20.49 ms. These are
medians of five switches. This change also applies to the test profile.
