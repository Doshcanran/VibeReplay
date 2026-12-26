# VibeReplay

**English** | [Русский](README.ru.md)

[![Latest release](https://img.shields.io/github/v/release/Doshcanran/vibereplay)](https://github.com/Doshcanran/vibereplay/releases/latest)
[![License: MPL-2.0](https://img.shields.io/badge/license-MPL--2.0-blue)](LICENSE)
![Platform: Windows 10/11](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078d6)

**Instant replays for Windows**: an alternative to NVIDIA ShadowPlay "Instant Replay",
written in Rust. VibeReplay keeps the last seconds or minutes of your screen and
sound in a ring buffer and saves them to `.mp4` when you press a hotkey.
It works with NVIDIA, AMD and Intel graphics, lives in the system tray, and has an
English and Russian interface.

<p align="center">
  <img src="docs/capture.png" width="300" alt="Main window: recording status, live preview, Capture tab with profiles">
  <img src="docs/replays.png" width="300" alt="Replays tab: cards with thumbnail, duration and game">
</p>

## Features

* **Replay buffer**: 10 seconds to 60 minutes. Kept on disk or, if you like,
  **in RAM** (spares your SSD). Saving takes a fraction of a second: the clip
  is joined without re-encoding. After a save the buffer is cleared and the next
  replay starts from scratch (it may include up to 2 seconds of the previous one).
  The buffer can be turned on and off with a hotkey.
* **What to record**: any monitor or a game/app window. While the window is not
  there, a fallback monitor is recorded; a fullscreen game is captured through its
  monitor. The source switches **without a pause** and without losing the buffer.
* **Quality**: presets, resolution (scaled on the GPU), FPS, bitrate,
  H.264 or HEVC, 10-bit / HDR10. Hardware encoding: **NVIDIA NVENC, AMD AMF,
  Intel Quick Sync** (picked automatically) or the CPU. **Sharp color (4:4:4)**
  keeps color at full resolution, so colored text and fine detail stay crisp
  (on by default; NVIDIA and CPU). VLC, mpv and the built-in player open such
  clips, but the Windows player, browsers and Discord do not; turn the setting
  off for those.
* **Separate audio tracks**: mix, system sound, microphone and **individual
  apps** (e.g. Discord, so your friends' voices get their own track; one app can
  also be removed from the system sound). Any track can be muted later in your
  video editor.
* **Microphone**: volume, push-to-talk (a key or mouse button), noise
  suppression; the level meter works even when not recording, so you can test the mic.
* **Manual recording**: a regular long recording to MKV on its own hotkey,
  independent of the buffer, with its own folder and a "● REC" indicator.
* **Replays**: cards with a thumbnail, duration and game; a **built-in player**
  with seeking and track selection; rename, move to Recycle Bin, auto-cleanup
  (keep the last N clips or at most N GB).
* **Per-game folders**: `Replays\Counter-Strike 2\VibeReplay_Counter-Strike-2_<date>.mp4`.
* **Profiles**: "Tournament 1440p/120", "Standard", "Economy" and your own;
  switch in one click from the window or the tray menu.
* **"Replay saved" overlay** on top of the game, Windows notifications with
  "Open" and "Show in folder" buttons, a live preview of what is being recorded,
  and load statistics.
* **Reliability**: if ffmpeg crashes or you switch headphones, recording resumes
  on its own without losing the buffer; it warns you early when disk space runs
  low; settings are backed up; a report is saved if the app crashes.

## Screenshots

| Capture | Audio | Replays | Settings |
|---|---|---|---|
| ![Capture tab](docs/capture.png) | ![Audio tab](docs/audio.png) | ![Replays tab](docs/replays.png) | ![Settings tab](docs/settings.png) |
| Buffer status, live preview, save and manual recording buttons, profiles, source selection | System sound, microphone (PTT, noise suppression), apps on their own tracks, level meters | Recent clips with thumbnails; ▶ built-in player, 📁 show in folder, ✏ rename, 🗑 Recycle Bin | Hotkeys set by pressing them, language, folders, RAM buffer, startup, statistics |

> The screenshots show the Russian interface; switch the language in ⚙ Settings.
> A test pattern window is being recorded, not a real game.

## Comparison

|  | **VibeReplay** | NVIDIA App (ShadowPlay) | OBS Studio (Replay Buffer) | Xbox Game Bar |
|---|---|---|---|---|
| Replay buffer on a hotkey | ✅ | ✅ | ✅ | ✅ ("Record what happened") |
| Graphics cards | NVIDIA, AMD, Intel, CPU | NVIDIA only | any | any |
| Window **and** monitor capture | ✅, with seamless switching | ✅ | ✅ | game/app window only |
| Separate microphone track | ✅ | ✅ | ✅ (manual setup) | ❌ |
| Separate **app** tracks | ✅ (Discord etc.) | ❌ | ✅ (Application Audio Capture) | ❌ |
| Buffer in RAM | ✅ (optional) | — | ✅ | — |
| Built-in player and replay gallery | ✅ | ✅ (gallery) | ❌ | ✅ (gallery) |
| Settings profiles | ✅ | ❌ | ✅ (profiles and scenes) | ❌ |
| Setup effort | low | low | high (scenes, sources, output) | minimal |
| Source code | open (MPL-2.0) | closed | open (GPL-2.0) | closed |

In short: **VibeReplay** is for people who want "ShadowPlay" on any GPU, with
per-app audio tracks (Discord separately) and without setting up scenes like in OBS.
**NVIDIA App** is convenient for NVIDIA owners and does more around games (filters,
optimization). **OBS** is the most flexible, but it is a streaming tool and its
replays need setting up. **Game Bar** is built into Windows but covers only the basics.

*Information about other programs is as of December 2026; their features change between versions.*

## Install and run

**The easiest way is the installer.** Download `VibeReplay-Setup-<version>.exe` from
[Releases](https://github.com/Doshcanran/vibereplay/releases/latest) and run it.
ffmpeg is included (a minimal build, ~36 MB) and no administrator rights are
needed: the app installs to `%LOCALAPPDATA%\Programs\VibeReplay`, appears in the
Start menu and is removed via "Installed apps". Your settings and clips are kept
on uninstall. Windows SmartScreen may warn about an unknown publisher (the
installer is not signed): click "More info" → "Run anyway".

### Building from source

You need:

* Windows 10 (2004+) or Windows 11;
* **ffmpeg 8 or newer** with the `gfxcapture` filter; the simplest option is
  `winget install Gyan.FFmpeg`. The app finds it in PATH, next to the exe or in
  the winget folders; you can also set the path in "⚙ Settings". If your ffmpeg is
  not suitable, the app tells you so. You can also build a **minimal ffmpeg** with
  only what the app needs (~36 MB instead of ~230 MB, no DLLs):
  [tools/ffmpeg/build.sh](tools/ffmpeg/build.sh); put `ffmpeg.exe` and
  `ffprobe.exe` next to `vibereplay.exe`;
* to build: [Rust](https://rustup.rs) and Visual Studio Build Tools (MSVC).

```powershell
git clone https://github.com/Doshcanran/vibereplay.git
cd vibereplay
cargo build --release
.\target\release\vibereplay.exe
```

The installer is built with `powershell -ExecutionPolicy Bypass -File installer\build.ps1`
(requires [Inno Setup 6](https://jrsoftware.org/isinfo.php) and the minimal ffmpeg from
`tools\ffmpeg`).

By default recording does **not** start on launch: press "Start buffer"
(or **Ctrl + Alt + F8**), or enable "Start recording on launch" in the settings.

### Default hotkeys

| Action | Key |
|---|---|
| Save replay | **Ctrl + Alt + F10** (Alt + F10 is usually taken by the NVIDIA overlay) |
| Manual recording start/stop | **Ctrl + Alt + F9** |
| Replay buffer start/stop | **Ctrl + Alt + F8** |
| Push-to-talk (hold) | **Mouse 4** (if enabled) |

Turning the buffer off discards what it holds, so save the replay first.
Any of them can be set by pressing the keys: "⚙ Settings → Hotkeys → Change".
The close button minimizes the window to the tray; to exit, use "Quit" in the
tray menu or in the settings.

## Resource usage

Frames go from video memory straight to the hardware encoder; the CPU does not
touch them. On an RTX 3060, 3440×1440 monitor, 60 fps:

| | Value |
|---|---|
| App window, not recording | ~85 MB RAM, ~0% CPU |
| Recording, in the tray (app + ffmpeg) | ~450 MB RAM (~250 MB with "Save memory"), ~10% of one CPU core |
| Saving a replay | a fraction of a second (no re-encoding) |

### Compared with NVIDIA App and OBS

Same PC (RTX 3060), 3440×1440 desktop, 60 fps, NVENC; each program runs only its
replay buffer:

| | VibeReplay | VibeReplay + "Save memory" | OBS Studio 30.2 | NVIDIA App |
|---|---|---|---|---|
| RAM (working set) | ~450 MB | **~250 MB** | ~435 MB¹ | ~845 MB² |
| Video memory | ~600 MB | **~355 MB** | ~545 MB | —³ |
| Video encoder | ~34% | ~32% | ~73% | ~33% |
| GPU 3D (shared with the game) | ~12% | ~11% | ~38% | **~3%** |
| CPU (of one core) | ~10% | ~10% | ~17% | ~8% |

¹ OBS itself only; browser sources in scenes add their own processes on top.
² Its processes take ~730 MB even when not recording.
³ Recording happens inside the driver; Windows does not attribute its video memory to processes.

OBS composes the scene and converts colors 60 times a second, hence the 3D load;
VibeReplay passes the captured frame straight to the encoder. NVIDIA captures the
screen inside the driver, so it wins on 3D. The numbers are a single measurement on
one machine: a guide, not a benchmark.

The preview and statistics polling run only while the window is open.

**Need less memory?** On the Capture tab, enable **"Save memory (no
B-frames)"**: the recording ffmpeg uses about half as much RAM (on the same monitor,
~150 MB instead of ~350, ~440 MB committed instead of ~890) and video memory
(~355 MB instead of ~600). Quality at 20 Mbit/s is the same (VMAF 97–99 in both
modes), but without B-frames the encoder hits the bitrate ceiling more often, so
**clips come out 20–40% larger**. Recording at 1080p (the "Standard" preset) saves
even more.

## Where things are

| What | Where |
|---|---|
| Replays and manual recordings | `%USERPROFILE%\Videos\Replays` (configurable) |
| Settings and backup | `%APPDATA%\VibeReplay\settings.json`, `settings.bak.json` |
| On-disk buffer | `%TEMP%\vibereplay\…` or `<chosen folder>\VibeReplayBuffer\…`; the app deletes only this subfolder |
| Thumbnail cache, crash reports | `%LOCALAPPDATA%\VibeReplay\` (`thumbs\`, `crash-*.log`) |
| Registry entries | autostart (`HKCU\…\Run`), the notification app name and the `vibereplay:` protocol for its buttons (`HKCU\Software\Classes`) |

## Troubleshooting

* **"⚙ Settings → Log"** shows which device is open and what ffmpeg replied.
* **Recording stopped**: the status card shows the reason (for example,
  "400 MB left on the buffer disk").
* **A hotkey is highlighted in orange**: the combination is taken by another program.
* **The microphone is silent**: check the meter on the Audio tab (it works even
  when not recording); for your voice to be recorded, tick "🎤 Microphone" and press "Apply".
* **The app crashed**: the report is in `%LOCALAPPDATA%\VibeReplay\crash-*.log`.

Found a bug or have an idea? [Open an issue](https://github.com/Doshcanran/vibereplay/issues/new/choose).

For developers: the app's architecture and notes for continuing work are in
[HANDOFF.md](HANDOFF.md) (in Russian); see also [CONTRIBUTING.md](CONTRIBUTING.md).

## License

VibeReplay is distributed under the **Mozilla Public License 2.0**; the text is in
[LICENSE](LICENSE). You may freely use, modify and distribute the program,
including together with closed-source code; but if you distribute modified
VibeReplay files, their source must be made available under the same license.

When built from source, ffmpeg is not part of the program and is installed
separately (it has its own LGPL/GPL license; the minimal build from `tools/ffmpeg`
with libx264/libx265 is GPL, as are the Gyan builds). The installer bundles that
minimal ffmpeg build, together with its license and a pointer to its source. The
Rust libraries used are under permissive licenses (MIT, Apache-2.0, BSD, Zlib, etc.).
