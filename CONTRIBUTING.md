# Contributing to VibeReplay

Thanks for your interest! Issues and pull requests are welcome in **English or Russian**.

## Reporting bugs and ideas

Use [New issue](https://github.com/Doshcanran/vibereplay/issues/new/choose) and pick a template.
For bugs, the most useful things are the app version, Windows version, GPU and driver,
and the text from "⚙ Settings → Log".

Security problems: please report them privately (see [SECURITY.md](SECURITY.md)).

## Development setup

* Windows 10 (2004+) or 11, [Rust](https://rustup.rs) (stable, MSVC toolchain) and
  Visual Studio Build Tools.
* ffmpeg 8+ with the `gfxcapture` filter (`winget install Gyan.FFmpeg`), or the minimal
  build from [tools/ffmpeg/build.sh](tools/ffmpeg/build.sh).

```powershell
cargo build --release
cargo test --release
.\target\release\vibereplay.exe
```

Some tests are `#[ignore]`d because they record the real screen or need a test clip;
run them with `cargo test --release -- --include-ignored`.

The app's architecture, design decisions and known pitfalls are described in
[HANDOFF.md](HANDOFF.md) (in Russian). Please read it before larger changes.

## Pull requests

* Keep a PR focused on one change; link the issue it closes.
* Every user-visible string goes through `t("русский", "English")`, so both
  languages stay in sync.
* New source files start with the MPL-2.0 header, like the existing ones.
* Update README.md and README.ru.md if you change something users see.

By contributing, you agree that your contribution is licensed under the
[Mozilla Public License 2.0](LICENSE).
