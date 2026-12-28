# Accessibility in Toa

We want people with disabilities to be able to find and play music, manage
their library and contribute to Toa. Our priorities are keyboard access,
visible focus, clear screen reader labels and readable text.

## Report a barrier

[Open an accessibility issue](https://github.com/LimbatusDev/toa-player/issues/new?template=accessibility.md)
or email [contact@limbatus.com](mailto:contact@limbatus.com) with the subject
**Toa accessibility**.

Tell us what you were trying to do and where you got stuck. If you can, include
the Toa version, operating system and any assistive technology you used.
Screenshots are optional. You never need to share a diagnosis.

Toa maintainers prioritize barriers that prevent people from completing a task.
We may ask for more details, suggest a workaround or invite you to try a fix.

## Supported environments

Toa is a desktop app for Linux, macOS and Windows. The interface is available
in English and Spanish.

- **Keyboard:** Use Tab to move between controls and Enter to activate a
  focused button. Outside text fields, Space plays or pauses, and the left
  and right arrows seek by five seconds. See all [keyboard shortcuts](docs/user-guide.md#keyboard-shortcuts).
- **Screen readers:** Toa provides labels for playback buttons and exposes
  the song position as a percentage. We haven't verified every task across
  screen readers and operating systems.
- **Appearance:** In **Settings → Appearance**, choose a light or dark theme,
  follow the system theme or change the accent color.

## Known limitations

- Adjusting individual bands on the equalizer graph requires a pointer.
  For a keyboard alternative, choose a preset such as **Bass** or **Vocals**
  in **Settings → Equalizer**.
- **Now playing → Spectrum** shows changing levels visually. Screen readers
  can identify the graph as **Audio spectrum**, but the individual levels
  have no text equivalent.

## Checks for contributors

- Try the changed task using only the keyboard. Check that focus stays
  visible, follows a logical order and can leave menus and dialogs.
- Give controls clear names, roles and states. When possible, check what a
  screen reader announces in both languages.
- Check both light and dark themes. Use text or icons alongside color to
  convey state. In documentation, give informative images alternative text.

Mention what you tested and any remaining barriers in your pull request.
