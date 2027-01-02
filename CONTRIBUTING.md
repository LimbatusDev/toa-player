# Contributing to Toa

Bug reports, feature ideas, documentation, translations and code changes are
welcome. Please follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Open an issue

Search [existing issues](https://github.com/LimbatusDev/toa-player/issues)
first. If you find a match, add any new details there. Otherwise, choose an
[issue template](https://github.com/LimbatusDev/toa-player/issues/new/choose).
You can also [report an accessibility barrier by email](ACCESSIBILITY.md#report-a-barrier).

For bugs, include your Toa version, operating system and steps to reproduce.
For feature requests, describe what you're trying to do and where you get stuck.
Remove personal file paths, tokens and private podcast links from screenshots
and logs. [Report security vulnerabilities privately](SECURITY.md).

## Make a change

1. For a large change, open an issue first to discuss the approach.
2. Fork the repository, create a branch from `main` and follow the
   [build instructions](docs/development.md#run-from-source) to run Toa locally.
3. Keep the change focused. For a bug fix, add a regression test when practical.
   If you change UI text, update the [Spanish translations](ui/translations/es/).
   Edit the `.po` file for that feature, keeping each Slint `msgctxt` together.
   Cargo combines `ui/translations/<language>/*.po` into one catalog for Slint
   and rejects duplicate `(msgctxt, msgid)` pairs.
   If you change dependencies, run `make notices` and commit the updated
   `THIRD-PARTY-NOTICES`.

## Check your work

For Rust changes, run `cargo fmt --all --check`, `make check` and `make lint`.
Choose the tests that cover your change:

- `cargo test -p toa-core` for playback, queue and library logic.
- `cargo test -p toa --bin toa` for desktop adapters and integration tests.

For UI changes, run `cargo run`, try the affected controls in English and
Spanish and follow the [accessibility checks](ACCESSIBILITY.md#checks-for-contributors).
For documentation changes, check the Markdown preview and links.

Open a pull request against `main`. Explain what changed, why and how you
verified it. Link any related issue. Screenshots can help explain visible changes.
