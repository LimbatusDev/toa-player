# Desktop improvements

## Rendering and playback

- [ ] Compare FemtoVG-WGPU and software rendering in release builds on the same hardware. Record the active renderer, display scale, frame times, CPU usage and memory while playing, scrolling, switching views and resizing the window.
- [ ] Reduce redraws of the progress wave. Start with 10 FPS when only the playhead moves and 30 FPS in Now Playing. Keep dragging responsive and update the playhead immediately after a seek or track change.
- [ ] Suspend decorative animations when the window is minimized or fully covered. Refresh the visible position when the window returns. Keep the playback timer running so tracks still advance automatically.
- [ ] Profile cover loading during scrolling and track changes. Move slow image reads and decoding off the UI thread, and use thumbnails for small covers when available.
- [ ] Compare development and release performance. Optimize rendering dependencies in the development profile if the improvement justifies the extra build time.

## Animations

- [ ] Remove overlapping entrance animations when opening Now Playing. Animate the queue or lyrics pane separately only when switching panes.
- [ ] Shorten page transitions and limit staggered entrances to visible items. Keep controls interactive throughout transitions.
- [ ] Let users adjust animation speed or turn animations off across the app. Respect the system's reduced-motion preference.
- [ ] Crossfade album covers once the new image is ready. Handle rapid track changes without flashing blank or outdated artwork.

## Windows and compact player

- [ ] Remember the size and position of each window mode separately. Restore the maximized state when leaving compact mode and keep the window on screen when monitors or display scales change.
- [ ] Add a keyboard shortcut to toggle compact mode and an optional always-on-top setting where the window manager supports it.
- [ ] Let users close the window to the system tray and use the tray menu to restore the window, control playback or quit the app.
