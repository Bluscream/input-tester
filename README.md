<p align="center">
  <img src="docs/banner.svg" alt="Input Tester: test every keyboard, mouse, gamepad, wheel and joystick" width="100%">
</p>

<p align="center">
  <a href="https://github.com/Bluscream/input-tester/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/Bluscream/input-tester?style=flat-square&color=16a34a"></a>
  <a href="https://github.com/Bluscream/input-tester/releases"><img alt="Downloads" src="https://img.shields.io/github/downloads/Bluscream/input-tester/total?style=flat-square"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/github/license/Bluscream/input-tester?style=flat-square"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux-0b0d11?style=flat-square">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-dea584?style=flat-square&logo=rust&logoColor=white">
  <img alt="Tauri" src="https://img.shields.io/badge/Tauri-2-24c8db?style=flat-square&logo=tauri&logoColor=white">
  <a href="https://openrgb.org"><img alt="OpenRGB" src="https://img.shields.io/badge/lighting-OpenRGB-e11d48?style=flat-square"></a>
  <a href="https://github.com/Bluscream/input-tester/stargazers"><img alt="Stars" src="https://img.shields.io/github/stars/Bluscream/input-tester?style=flat-square"></a>
</p>

<p align="center">
  <b>Plug it in, press everything, see what works.</b><br>
  Input Tester lists every keyboard, mouse and game controller on your machine and checks every
  key, button, stick, trigger and pedal. RGB keyboards light up green key by key as you go.
</p>

<p align="center">
  <a href="#-download">Download</a> ·
  <a href="#-features">Features</a> ·
  <a href="#-screenshots">Screenshots</a> ·
  <a href="#-safety">Safety</a> ·
  <a href="#-building">Building</a>
</p>

---

## ✨ Features

| | |
| :--- | :--- |
| 🖥️ **Every device at once** | Every keyboard, mouse, gamepad, wheel, joystick and pedal set is drawn in one scrolling grid of cards, with hotplug and per-device progress. The sidebar jumps to and highlights a card. |
| ⌨️ **Keyboard test** | A full ISO or ANSI layout, auto-detected, with media keys and volume knob. Held and tested keys are marked, and the keyboard's real LED colours are mirrored on screen. |
| 🌈 **RGB feedback** | Through [OpenRGB](https://openrgb.org), pressed keys light up and fade, and during a test untested keys glow dim white and tested keys turn green. Colours, brightness and fading are configurable, and your own lighting is restored afterwards. Dropped connections reconnect automatically. |
| 🧩 **OpenRGB setup help** | If OpenRGB is missing, the app offers to install it (winget, Flatpak, apt, dnf, pacman, rpm-ostree) or opens the download page; if it is installed but not running, it starts it with the SDK server. |
| 🎮 **Controllers** | Xbox, PlayStation, Nintendo and Steam controller drawings, plus wheels, joysticks and pedals. Sticks, triggers and pedals only count once they have covered their full range. |
| 🖱️ **Mice** | Each mouse separately: five buttons, movement, and vertical and horizontal scroll. |
| ▶️ **Full Test** | Goes through every device in turn, advancing when one is complete, with Skip (Alt + S), Reset (Alt + R), End (Alt + E) and a results summary. |
| 🔒 **Lock** | A header toggle that locks the keyboard to the app (other apps get no keys), always with a failsafe. Tests can also block keyboard and mouse system-wide, fullscreen and always on top. |

## 📸 Screenshots

<details open>
<summary>Show screenshots</summary>

| | |
| :---: | :---: |
| <img src="docs/screenshots/devices.png" alt="Every device's layout in one grid: keyboard with OpenRGB mirror and a mouse" width="100%"> | <img src="docs/screenshots/keysweeper.png" alt="KeySweeper: a Minesweeper game on the main key block, numbers and unopened keys drawn on the keyboard" width="100%"> |
| **All devices at once**: keyboard (mirroring its OpenRGB LEDs) and mouse cards, per-device progress | **KeySweeper**: Minesweeper on the keyboard and its LEDs, with Hint, Pause, New game and Quit |
| <img src="docs/screenshots/preview.png" alt="Live preview: pressed keys lit and marked as tested, held keys outlined" width="100%"> | <img src="docs/screenshots/settings.png" alt="Settings dialog with input, exit, window, OpenRGB and colour options" width="100%"> |
| **Live preview**: pressed keys light up and fade, held keys are outlined, mirrored from the keyboard's LEDs | **Settings**: capture and blocking, failsafe, exit combos, window mode, OpenRGB and every colour and brightness |

</details>

## 📥 Download

Get the files from the **[latest release](https://github.com/Bluscream/input-tester/releases/latest)**.
Some releases are for one platform only; then take the newest one in the
[list](https://github.com/Bluscream/input-tester/releases) that has files for yours.

- **Windows 10/11 (x64):** `input-tester-windows-x64.exe` is a single portable executable.
  Releases that also have `input-tester-windows-x64-setup.exe` can be installed per user
  instead (no admin rights). The
  [WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/) ships with
  Windows 11.
- **Linux (x64):**
  `input-tester-linux-x64.AppImage` runs on most distributions; `input-tester_<version>_amd64.deb`
  is for Debian and Ubuntu; `input-tester-linux-x64` is the bare binary (needs WebKitGTK 4.1
  installed). All three need **glibc 2.39 or newer**: Debian 13, Ubuntu 24.04, Fedora 40 or
  later (the AppImage bundles libraries but not glibc). Your user needs read access to
  `/dev/input`: `sudo usermod -aG input $USER`, then log out and back in. Without it the app
  falls back to reading keys from its own window only (no blocking, no device list). All
  three come from one compile. The copy in the .deb differs from the bare binary only by
  Tauri's bundle-type marker (used by its updater, which this app does not use); the copy in
  the AppImage also gets a `RUNPATH` (`$ORIGIN/../lib`, from linuxdeploy's patchelf) so it
  finds the libraries bundled next to it.

For RGB feedback, run [OpenRGB](https://openrgb.org) with its SDK server enabled (default
port 6742). If it is missing or stopped, the app offers to install or start it. On Linux it is
found as a running SDK server, a systemd user unit `openrgb.service`, a Flatpak, a binary on
`PATH`, or an AppImage whose name starts with `openrgb` in `~/AppImages`, `~/Applications` or
`~/.local/bin` (the most recently modified one, if there are several). **Start OpenRGB** starts the unit if there is one (so its own arguments
apply), otherwise the program; launcher scripts are never run.

Command line:

| Option | Does |
| :--- | :--- |
| `--keysweeper` | Opens straight into KeySweeper, with the fields offered |
| `--field letters\|numpad\|full` | Opens KeySweeper on that field (`letters`: number row to bottom letter row); implies `--keysweeper` |
| `--seed N` | Mine layout of the first game, so the same number gives the same board; implies `--keysweeper` |
| `--paused` | Starts the game paused (keys go to other apps until Resume); needs `--field` |
| `--test` | Starts the guided test of every device, once OpenRGB has connected (at most 15 s wait); not with the KeySweeper options |
| `--stop` | Ends the open window's test or game (also a `--test` still waiting for OpenRGB) |
| `--quit` | Quits the open window the normal way (lighting restored) |
| `--device ID` | Selects that device once it is listed (an id as in the hidden list, e.g. `usb:320f:505b`) |
| `--config-dir DIR` | Keeps settings in `DIR` instead of the per-user folder |
| `--no-openrgb` | Leaves OpenRGB alone this run; the saved setting is kept |
| `--minimized` | Starts with the window minimized |
| `--log-level FILTER` | `off`, `error` … `trace`, or `target=level` pairs separated by commas (`input_tester=debug,info`); overrides `RUST_LOG` |
| `-h`, `--help` / `-V`, `--version` | Print and exit without opening the window |

`--stop` and `--quit` only talk to an open window: with none open they exit with status 1
and open nothing. `--config-dir`, `--no-openrgb`, `--minimized` and `--log-level` apply to
the start that opens the window; handed to an open one they are ignored (one instance per
user, whatever the settings folder). `--quit` returns at once; the open window needs up to
5 s more to restore the lighting, and a start handed to it in that time is ignored.

Any other argument is refused without opening the window (exit status 2; on Windows in a
message box unless the output is redirected). Option names are case-sensitive.

Only one Input Tester runs at a time. Starting it again brings the open window to the front
and the new process exits (`--minimized`, `--stop` and `--quit` leave the focus alone). The
open window also applies the KeySweeper options, `--test`, `--device`, `--stop` and
`--quit`: `--keysweeper` keeps a game that is already running, `--field` starts over unless
the game is already on that field, `--seed` always deals a new board, and none of them
interrupt a running test.

The log is rewritten on every start: `$XDG_STATE_HOME/input-tester/input-tester.log` (usually
`~/.local/state/input-tester/input-tester.log`) on Linux, `%TEMP%\input-tester.log` on Windows.
Set `RUST_LOG=debug` for more detail.

## 🧭 Platform support

| | Windows | Linux |
| :--- | :--- | :--- |
| Keyboard capture and blocking | Low-level hooks | evdev with exclusive grab (Wayland and X11) |
| Device list, per-mouse input | Raw Input | evdev |
| Gamepads, wheels, joysticks | XInput (Xbox pads), Windows.Gaming.Input via [gilrs](https://gitlab.com/gilrs-project/gilrs) | evdev via gilrs |
| RGB lighting | OpenRGB SDK | OpenRGB SDK |

> [!NOTE]
> While blocking on Windows, key presses cannot be attributed to a specific keyboard: the hook
> that swallows them runs before per-device Raw Input. They count toward the keyboard selected
> in the app.
>
> On Linux each device is read separately, so keys and mouse input from devices other than the
> selected one are ignored. Virtual devices (remappers such as xremap or keyd, ydotool, game
> streaming hosts) are not listed. A remapper grabs the real keyboard and re-sends its keys
> through its own virtual device, so with one running, input cannot be told apart by device
> and counts toward the selected device, as on Windows.
>
> Linux device ids include where the device is plugged in (`usb:046d:c084@usb-0000:00:14.0-3`),
> so two identical keyboards are listed separately; hiding one hides it on that port. Windows
> ids are just the USB ids (`usb:046d:c084`); such an entry in the hidden list hides every
> device with those ids on Linux too. A receiver that is both keyboard and mouse is listed
> twice, as "(keyboard)" and "(mouse)".
>
> On Linux, SIGTERM, SIGINT and SIGHUP quit like closing the window: the keyboard's own
> lighting is restored first.
>
> OpenRGB servers older than SDK protocol 6 address devices by their place in the list. There the
> app checks which device answers before every colour frame; only a device rescan in the moment
> between that answer and the frame can still send one frame to another device.
>
> Known limitation with OpenRGB used under two host names, whether they lead to one server or to
> two machines with the same keyboard model: if lighting failed under both and one name stops
> answering, your lighting is restored through the other. Should the dead name answer again later,
> that lighting is restored once more, over a mode you picked since. The app cannot tell the two
> situations apart, and never losing your original comes first.
>
> Known limitation on Windows: when the session ends (log off, shut down) with the app still
> open, the keyboard keeps the app's colours; Windows does not give a GUI app a shutdown
> signal the app handles yet. Close the app first, or reapply the lighting in OpenRGB.

## 🔧 Building

Requirements: Rust (2024 edition), Node.js and the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform.

```sh
git clone https://github.com/Bluscream/input-tester
cd input-tester
npm install
npx tauri build --no-bundle   # → target/release/input-tester(.exe)
cargo test --workspace
```

The Linux release assets (bare binary, AppImage, .deb and `SHA256SUMS`, all from one compile,
with build paths remapped so the binaries carry no local paths) come from
`scripts/build-linux-release.sh [out-dir]`. On Windows, `npx tauri bundle --bundles nsis`
after the build makes the per-user setup (no admin rights; Start Menu shortcut, and an opt-in
"Start with Windows" question that the uninstaller undoes; an update keeps the earlier answer,
and reinstalling the same version asks again). Installing over or removing a running copy asks
it to quit first, so the lighting is restored, and shortcuts named "Input Tester" that already
exist are kept as they are. A plain `npx tauri build` bundles
every configured target.

<details>
<summary>Project layout</summary>

| Path | Contents |
| :--- | :--- |
| `crates/input-tester-core` | Key table, layouts, device model, test sessions, settings (pure logic, unit-tested) |
| `crates/input-tester-capture` | OS input hooks and blocking, device discovery (Windows hooks and Raw Input, Linux evdev, gilrs) |
| `src-tauri` | The app: state, guided run, KeySweeper, OpenRGB lighting worker and setup banner (via [dep-install](https://github.com/Bluscream/dep-install)), commands |
| `ui` | Web interface (TypeScript, no framework) |

</details>

## 📄 License

[MIT](LICENSE) © Bluscream
