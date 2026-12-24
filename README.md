# Input Tester

Tests every plugged-in input device: keyboards, mice, gamepads (Xbox / XInput), and
DirectInput-style wheels, joysticks and pedals. Keyboards with per-key RGB light up as you test
them, through [OpenRGB](https://openrgb.org): each key turns from idle white to green once it
works.

## Features

- **Device list** with hotplug: every keyboard, mouse and game controller, each with live
  state and test progress.
- **Keyboard test**: full ISO/ANSI layout drawn on screen, live LED colours mirrored from the
  keyboard, held and tested keys marked. Untested, tested, held and background colours are
  configurable, and keys can stay lit or fade out after release.
- **Controller test**: every button and axis; sticks must reach both ends, triggers and pedals
  their full travel.
- **Mouse test**: buttons, movement and both scroll axes, per mouse.
- **Lock-down while testing** (optional): block keyboard and/or mouse input system-wide,
  fullscreen, always on top. Exit with Ctrl+Q or Alt+F4. A failsafe always releases input after
  at most 10 minutes.

## Platforms

| | Windows | Linux |
| :--- | :--- | :--- |
| Keyboard capture and blocking | Low-level hooks | evdev with exclusive grab (Wayland and X11) |
| Device list, mice | Raw Input | evdev |
| Gamepads, wheels, joysticks | Windows.Gaming.Input (via gilrs) | evdev (via gilrs) |

On Linux your user needs read access to `/dev/input` (the `input` group).

## Building

Requires Rust (2024 edition), Node.js and the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
npm install
npx tauri build      # binary in target/release/
cargo test --workspace
```

## Layout

- `crates/input-tester-core`: key table, layouts, device model, test sessions, settings.
- `crates/input-tester-capture`: OS input hooks and blocking, device discovery.
- `src-tauri`: the app (state, OpenRGB lighting, commands).
- `ui`: the web interface (TypeScript, no framework).

## License

MIT
