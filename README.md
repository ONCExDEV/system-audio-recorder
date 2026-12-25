<div align="center">

<img src="docs/logo.png" width="96" alt="SAR logo">

# System Audio Recorder

**Record what your computer plays. Never your microphone.**<br>
One hotkey to start, the same hotkey to stop. Tiny, native and free.

[![Download for Windows](https://img.shields.io/badge/Download-Windows-5B5BF0?style=for-the-badge)](https://github.com/ONCExDEV/system-audio-recorder/releases/latest/download/SystemAudioRecorder.exe)
[![Download for Linux](https://img.shields.io/badge/Download-Linux-5B5BF0?style=for-the-badge)](https://github.com/ONCExDEV/system-audio-recorder/releases/latest/download/SAR-linux.tar.gz)
[![Download for macOS](https://img.shields.io/badge/Download-macOS-5B5BF0?style=for-the-badge)](https://github.com/ONCExDEV/system-audio-recorder/releases/latest/download/SAR-macos.zip)

![Latest version](https://img.shields.io/github/v/release/ONCExDEV/system-audio-recorder?style=flat-square&color=5B5BF0&label=latest%20version)
![Free and open source](https://img.shields.io/badge/free-open%20source-4ADE80?style=flat-square)
![No ads, no account](https://img.shields.io/badge/no%20ads-no%20account-3B82F6?style=flat-square)
![Download under 2 MB](https://img.shields.io/badge/download-under%202%20MB-8B5CF6?style=flat-square)

<br>

<img src="docs/demo.gif" width="460" alt="Recording with live sound waves, pausing and stopping">

</div>

## Features

- 🎧 **System audio only.** Records exactly what you hear (browser, Spotify, games, Discord), never the microphone.
- ⌨️ **One global hotkey.** `Ctrl + Alt + R` starts and stops from anywhere, even in a game. You can change it.
- ⏸️ **Pause and resume.** Skip the parts you don't need while recording.
- 📚 **Your recordings in one list.** Play, rename, trim or delete them without leaving the app.
- ✂️ **Built-in trimming.** Cut off a late start or an early stop, with no quality loss. Zoom in to cut to a hundredth of a second.
- 🎚️ **WAV, FLAC, MP3 or M4A.** FLAC is a perfect copy in a smaller file.
- 🛟 **Safe.** No length limit, and a recording cut off by a crash is rescued at the next start.
- 🚪 **Really closes.** **Quit SAR** stops the whole app, with nothing left in the tray.
- 🪶 **Light.** One small program, about 15 MB of memory of its own on Windows while recording, and no processor use when idle.

## Screenshots

<div align="center">
<table>
<tr>
<td align="center"><img src="docs/welcome.png" width="320" alt="Welcome screen with three choices"><br><sub><b>First start: choose what you like</b></sub></td>
<td align="center"><img src="docs/main.png" width="320" alt="Main window"><br><sub><b>Ready to record</b></sub></td>
</tr>
<tr>
<td align="center"><img src="docs/library.png" width="320" alt="List of recordings"><br><sub><b>All your recordings</b></sub></td>
<td align="center"><img src="docs/trim.png" width="320" alt="Trim editor"><br><sub><b>Trim the start and end</b></sub></td>
</tr>
</table>
</div>

## Download

Everything is on the **[Releases](https://github.com/ONCExDEV/system-audio-recorder/releases/latest)** page.

| System | File | Start it |
|---|---|---|
| **Windows** 10 or 11 (64-bit) | `SystemAudioRecorder.exe` | Double-click. Nothing to install. |
| **Linux** (64-bit PC) | `SAR-linux.tar.gz` | Unpack and run `SystemAudioRecorder`. |
| **macOS** 14.2 or later | `SAR-macos.zip` | Unzip and move the app to Applications. |

> [!NOTE]
> The green **Code → Download ZIP** button only contains the source code, not the app.

> [!TIP]
> The app isn't signed with a paid certificate, so your system may warn the first time.
> **Windows:** click **More info → Run anyway**.
> **macOS:** open **System Settings → Privacy & Security** and click **Open Anyway**.

<details>
<summary><b>Good to know on Linux</b></summary>

- Sound is recorded through PulseAudio or PipeWire, which nearly every desktop already uses.
- M4A files can be played and trimmed, but not recorded. Use FLAC, MP3 or WAV.
- The window needs X11, or XWayland on a Wayland desktop.
- Wayland doesn't let apps listen for a global hotkey. Instead, add a shortcut in your system settings that runs `SystemAudioRecorder --toggle`.
- Choosing a folder uses `zenity` or `kdialog`. GNOME needs an extension to show tray icons.

</details>

<details>
<summary><b>Good to know on macOS</b></summary>

- macOS asks once whether the app may record system audio. You can change this under **Privacy & Security → Screen & System Audio Recording**.
- The app runs on Apple silicon and Intel. It opens on macOS 11 and later, but recording needs 14.2.
- The Mac version is new and its recording has only been checked by automatic tests, not yet by a person on a Mac. Please [report](https://github.com/ONCExDEV/system-audio-recorder/issues) anything odd.

</details>

## How to use

The first time, the app asks whether you want a shortcut, whether it should keep running in the tray and whether it should start with your computer. Click **Get started** and you're done. You can change this in the app at any time.

| | |
|---|---|
| **Record** | Press `Ctrl + Alt + R` anywhere (`⌃ ⌥ R` on a Mac). Press it again to stop. The file is saved automatically. |
| **Pause** | Click **Pause** in the app or in the tray menu. The paused part is not in the recording. |
| **Find your files** | Click **LIBRARY**. The files are in `Music/Recordings`, named `Recording YYYY-MM-DD HH-MM-SS`. |
| **Change the hotkey** | Click the hotkey in the app and press a new combination. Press Esc to cancel. |
| **Keep it running** | Turn on **Keep running in tray** to use the hotkey after closing the window. The icon turns red while recording. |
| **Shortcut** | Click **ADD SHORTCUT**. You only see it when there is no shortcut to the app yet, or when you moved the app. |
| **Quit** | Click **QUIT SAR**. The app stops completely, and a running recording is saved first. |

The app records whatever device your computer is playing through. If you switch from speakers to headphones while recording, it simply carries on.

In the list of recordings, use the arrow keys to choose, `Space` to play, `Enter` to trim, `F2` to rename and `Delete` to move a file to the trash.

## Trimming

1. Click **Trim** next to a recording, or drag a `.wav`, `.flac`, `.mp3` or `.m4a` onto the window.
2. Drag the two handles. Fine-tune with **− / +** or the arrow keys: 0.1 s, 1 s with Shift, or 0.01 s with Ctrl.
   - **Scroll** over the waveform to zoom in, and **Shift + scroll** to move sideways. Press `0` to zoom out fully.
   - The strip under the waveform shows the whole file. Drag the white frame to jump around.
3. Press **▶** to check the start or the end, and Space to play the selection.
4. Click **Save as copy** to keep the original, or **Replace original** to overwrite it (the app asks first).

Cutting never lowers the quality.

<div align="center">
<img src="docs/zoom.png" width="720" alt="Zoomed-in trim editor in a large window"><br>
<sub><b>Zoomed in on a large window: the frame in the strip shows which part you're looking at</b></sub>
</div>

## Formats

| Format | Quality | Size per hour |
|---|---|---|
| **WAV** (default) | Lossless, 48 kHz / 16-bit stereo | ~690 MB |
| **FLAC** | Lossless, identical to WAV | ~250–450 MB |
| **MP3** | 96 / 128 / **192** / 256 / 320 kbps | ~43–144 MB |
| **M4A** (AAC) | 96 / 128 / **192** / 256 / 320 kbps | ~43–144 MB |

## Command line

```
SystemAudioRecorder [file]                      open the app, or a file to trim
SystemAudioRecorder --toggle                    start or stop recording
SystemAudioRecorder --record <seconds> [file]   record without a window
SystemAudioRecorder --tray                      start in the background
```

## Uninstalling

Turn off **Start with Windows** or **Start at login** if you turned it on, click **QUIT SAR**, and delete the program and its shortcut. Settings are kept in:

| | |
|---|---|
| Windows | `%APPDATA%\SystemAudioRecorder` |
| Linux | `~/.config/system-audio-recorder` |
| macOS | `~/Library/Application Support/SystemAudioRecorder` |

<details>
<summary><b>How it works</b></summary>

- The app is written in Rust, without a web engine or UI framework. All systems share the same screens and logic; each has its own small layer for the window, sound and codecs.
- **Windows** records through WASAPI loopback, draws with Direct2D and uses the MP3 and AAC encoders built into Windows.
- **Linux** records the monitor of the default output through PulseAudio or PipeWire and draws the window itself.
- **macOS** records with a Core Audio tap, draws with AppKit and uses Apple's AAC encoder.
- Audio goes straight to disk. WAV files over 4 GB become RF64, and M4A is recorded as a plain AAC stream that stays playable after a crash.

</details>

<details>
<summary><b>Building from source</b></summary>

Install [Rust](https://rustup.rs). On Windows you also need the Visual Studio Build Tools ("Desktop development with C++"), on Linux a C compiler and `make`, and on a Mac the Xcode command line tools. Then run:

```
cargo test
cargo build --release
```

The program is in `target/release`. On a Mac, `sh res/macos/bundle.sh target/release/SystemAudioRecorder .` turns it into an app. Every change is built and tested on all three systems by GitHub Actions.

</details>

## License

Copyright 2026 ONCExDEV

Licensed under the [Apache License 2.0](LICENSE). See [NOTICE](NOTICE) for the libraries it uses.
