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
| 🖥️ **Every device, live** | A sidebar lists every keyboard, mouse, gamepad, wheel, joystick and pedal set, with hotplug and per-device progress. |
| ⌨️ **Keyboard test** | A full ISO or ANSI layout, auto-detected, drawn on screen. Held and tested keys are marked, and the keyboard's real LED colours are mirrored on screen. |
| 🌈 **RGB feedback** | Through [OpenRGB](https://openrgb.org), untested keys glow dim white and tested keys turn green. Colours, brightness and a background colour are configurable, and keys can stay lit or fade out after release. Your own lighting is restored afterwards. |
| 🎮 **Controllers** | Xbox (XInput) pads, plus DirectInput-style wheels, joysticks and pedals. Sticks must reach both ends, and triggers and pedals their full travel. |
| 🖱️ **Mice** | Each mouse separately: five buttons, movement, and vertical and horizontal scroll. |
| 🔒 **Lock-down mode** | Optionally blocks keyboard and/or mouse input system-wide while testing, so Win, Alt+Tab and the like cannot get you out by accident. Fullscreen, always on top. |
| 🌙 **Dark test screen** | A distraction-free fullscreen view, while the setup screen follows your system theme. |

## 📸 Screenshots

<p align="center">
  <img src="docs/screenshots/setup.png" alt="Setup screen with the device list, keyboard view and settings" width="90%"><br>
  <sub>Setup: device list, live keyboard mirror and settings</sub>
</p>

<p align="center">
  <img src="docs/screenshots/test.png" alt="Fullscreen dark keyboard test in progress" width="90%"><br>
  <sub>Running a keyboard test</sub>
</p>

## 📥 Download

Grab the latest build from **[Releases](https://github.com/Bluscream/input-tester/releases/latest)**.

- **Windows 10/11:** `input-tester-windows-x64.exe` is a single portable executable. The
  [WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/) ships with
  Windows 11.
- **Linux:** build from source for now (see below). Your user needs read access to
  `/dev/input` (the `input` group).

For RGB feedback, run [OpenRGB](https://openrgb.org) with its SDK server enabled (default
port 6742).

## 🛟 Safety

Blocking input is powerful, so there are several independent ways out:

- **Ctrl + Q** or **Alt + F4** ends the test. At least one of them always stays on while
  blocking is enabled.
- A **failsafe** releases all input after a configurable time, at most **10 minutes**. It is
  enforced inside the input layer itself, so it works even if the app hangs.
- Input is released automatically as soon as **every key or control has been tested**.
- **Ctrl+Alt+Del** always works on Windows. On Linux, the kernel drops the input grab if the
  app crashes or is killed.

## 🧭 Platform support

| | Windows | Linux |
| :--- | :--- | :--- |
| Keyboard capture and blocking | Low-level hooks | evdev with exclusive grab (Wayland and X11) |
| Device list, per-mouse input | Raw Input | evdev |
| Gamepads, wheels, joysticks | Windows.Gaming.Input via [gilrs](https://gitlab.com/gilrs-project/gilrs) | evdev via gilrs |
| RGB lighting | OpenRGB SDK | OpenRGB SDK |

> [!NOTE]
> While blocking on Windows, key presses cannot be attributed to a specific keyboard: the hook
> that swallows them runs before per-device Raw Input. They count toward the keyboard selected
> in the app.

## 🔧 Building

Requirements: Rust (2024 edition), Node.js and the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform.

```sh
git clone https://github.com/Bluscream/input-tester
cd input-tester
npm install
npx tauri build        # → target/release/input-tester(.exe)
cargo test --workspace
```

<details>
<summary>Project layout</summary>

| Path | Contents |
| :--- | :--- |
| `crates/input-tester-core` | Key table, layouts, device model, test sessions, settings (pure logic, unit-tested) |
| `crates/input-tester-capture` | OS input hooks and blocking, device discovery (Windows hooks and Raw Input, Linux evdev, gilrs) |
| `src-tauri` | The app: state, OpenRGB lighting worker, commands |
| `ui` | Web interface (TypeScript, no framework) |

</details>

## 📄 License

[MIT](LICENSE) © Bluscream
