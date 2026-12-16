<div align="center">

# lazyadb

**A terminal UI for `adb`. Logcat, apps, files and devices in one keyboard-driven screen.**

Like [lazygit](https://github.com/jesseduffield/lazygit), but for Android devices.

[![CI](https://github.com/zamin-naqvi/lazyadb/actions/workflows/ci.yml/badge.svg)](https://github.com/zamin-naqvi/lazyadb/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/zamin-naqvi/lazyadb?color=3fb950)](https://github.com/zamin-naqvi/lazyadb/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/zamin-naqvi/lazyadb/total?color=58a6ff)](https://github.com/zamin-naqvi/lazyadb/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Built with Ratatui](https://img.shields.io/badge/built%20with-ratatui-orange?logo=rust)](https://ratatui.rs)

<img src="assets/demo.gif" alt="lazyadb demo: device info, live logcat with a text filter and level filter, launching an app and showing only its logs, and browsing files" width="900">

</div>

## Why

Android work means juggling `adb logcat | grep`, `adb shell pm list packages`, `adb push`, `adb pull` and a pile of serial numbers. lazyadb puts all of it in one screen. You pick a device once, and every tab works on it.

- One ~1 MB binary for Windows, macOS and Linux. No runtime, no config.
- Uses the `adb` you already have.
- Never deletes or uninstalls anything without asking first.

## Features

| | |
|---|---|
| **Devices** | Every phone and emulator, refreshed every 2 seconds: model, Android version, battery, screen size and free storage. Connect and disconnect over Wi-Fi. |
| **Logcat** | Live and colour-coded by level. Filter by text or tag as you type, set a minimum level, pause and scroll back through 20,000 lines. |
| **App logs** | Press `L` on an app to see only that app's logs. |
| **Apps** | List user or all apps, then launch, force stop, uninstall, clear data or install an APK. |
| **Files** | Browse the device, pull files to your computer, push files to the device, delete files. |
| **Mirror** | Press `m` to open the device screen in [scrcpy](https://github.com/Genymobile/scrcpy). |
| **Screenshot** | Press `S` to save a PNG of the device screen to the current folder. |

## Screenshots

| Logcat | Apps |
|---|---|
| <img src="assets/logcat.png" alt="Logcat tab filtered to one tag, with info, debug, warning and error lines in different colours"> | <img src="assets/apps.png" alt="Apps tab filtered to apps whose name contains settings"> |
| **Devices** | **Files** |
| <img src="assets/devices.png" alt="Devices tab with one emulator and its model, Android version, battery, screen and storage"> | <img src="assets/files.png" alt="Files tab listing the folders in /sdcard"> |

## Install

### Download a binary

Grab the archive for your system from the [latest release](https://github.com/zamin-naqvi/lazyadb/releases/latest), unzip it and put `lazyadb` (or `lazyadb.exe`) somewhere on your `PATH`.

| System | File |
|---|---|
| Windows x64 | `lazyadb-…-x86_64-pc-windows-msvc.zip` |
| macOS Apple Silicon | `lazyadb-…-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `lazyadb-…-x86_64-apple-darwin.tar.gz` |
| Linux x64 | `lazyadb-…-x86_64-unknown-linux-gnu.tar.gz` |
| Linux ARM64 | `lazyadb-…-aarch64-unknown-linux-gnu.tar.gz` |

### With Cargo

```sh
cargo install --git https://github.com/zamin-naqvi/lazyadb
```

### From source

```sh
git clone https://github.com/zamin-naqvi/lazyadb
cd lazyadb
cargo build --release   # binary in target/release/
```

## Requirements

- **adb** from [Android SDK Platform-Tools](https://developer.android.com/tools/releases/platform-tools). lazyadb looks for it in `$ADB`, then `PATH`, `$ANDROID_HOME`, `$ANDROID_SDK_ROOT` and the default SDK folders. If Android Studio is installed, it already works.
- A device with [USB debugging turned on](https://developer.android.com/studio/debug/dev-options#Enable-debugging), or a running emulator.
- Optional: [scrcpy](https://github.com/Genymobile/scrcpy#get-the-app) for screen mirroring (`winget install Genymobile.scrcpy`, `brew install scrcpy` or `apt install scrcpy`).

## Usage

Run `lazyadb`. It selects the first connected device automatically. Every key is a command, and text boxes only open after you press `/`, `i`, `u` or `c`. The bottom bar always shows the keys for the current tab, and `?` lists all of them.

| Where | Key | Action |
|---|---|---|
| Everywhere | `1`–`4`, `Tab` | switch tab |
| | `m` | mirror screen (scrcpy) |
| | `S` | screenshot |
| | `?` | help |
| | `q`, `Ctrl-C` | quit |
| Devices | `Enter` | use the selected device |
| | `c` / `x` | connect / disconnect over Wi-Fi |
| | `r` | refresh |
| Logcat | `/` | filter by tag or text (`Esc` clears it) |
| | `l` | cycle minimum level: V, D, I, W, E |
| | `space` | pause / resume |
| | `↑` `↓` `PgUp` `PgDn` `g` | scroll, `G` jumps back to live |
| | `c` / `x` / `r` | clear / drop app filter / restart logcat |
| Apps | `/` | filter |
| | `a` | user apps / all apps |
| | `Enter` | launch |
| | `s` / `u` / `c` | force stop / uninstall / clear data |
| | `i` | install an APK from this computer |
| | `L` | show only this app's logs |
| Files | `Enter` `→` / `⌫` `←` | open folder / go up |
| | `~` | go to `/sdcard` |
| | `p` / `u` / `d` | pull to the current folder / push here / delete |

## Development

```sh
cargo test                                   # unit and render tests, no device needed
cargo test -- --ignored live --nocapture     # live tests against a connected device or emulator
cargo test --release record_demo -- --ignored  # re-record the GIF and screenshots in assets/ (Windows)
```

The code is small: `src/adb.rs` runs adb and parses its output, `src/app.rs` holds state and key handling, and `src/ui.rs` draws the screen with [Ratatui](https://ratatui.rs).

Issues and pull requests are welcome.

## License

[MIT](LICENSE)
