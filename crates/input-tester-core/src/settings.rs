//! User settings, persisted as JSON by the app. Missing fields fall back to defaults.

use serde::{Deserialize, Serialize};

use crate::{color::Rgb, layout::Layout};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub layout: Layout,
    /// Show and test media keys and the volume knob (prev/stop/next, volume down/up, knob
    /// click) even when the keyboard has no LEDs for them.
    pub media_keys: bool,
    /// Device ids hidden from the device list (e.g. `usb:04d9:1702`).
    pub hidden_devices: Vec<String>,
    pub input: InputSettings,
    pub window: WindowSettings,
    pub exit: ExitSettings,
    pub lighting: LightingSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            layout: Layout::default(),
            media_keys: true,
            hidden_devices: Vec::new(),
            input: InputSettings::default(),
            window: WindowSettings::default(),
            exit: ExitSettings::default(),
            lighting: LightingSettings::default(),
        }
    }
}

/// Where key presses are read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Capture {
    /// System-wide OS hook: sees every key and can block input.
    #[default]
    Hook,
    /// Only the app window's own key events: no blocking, and the OS keeps keys like Win.
    Webview,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InputSettings {
    pub capture: Capture,
    /// Swallow all keyboard input system-wide while a test runs.
    pub block_keyboard: bool,
    /// Swallow all mouse input system-wide while a test runs.
    pub block_mouse: bool,
    /// Blocking is released by the input backend itself after this many seconds, whatever
    /// else happens (a dead exit key, a hung app). Clamped to [`FAILSAFE_RANGE`].
    pub failsafe_seconds: u32,
    /// While the test window itself is in front, let ordinary keys through to it (system
    /// shortcuts stay blocked). Keeps the OS key state accurate. Windows only.
    pub focus_passthrough: bool,
}

/// Allowed failsafe timeout, in seconds. The upper bound is a hard limit: a test can never
/// hold input for longer than 10 minutes (the input backend enforces it too).
pub const FAILSAFE_RANGE: std::ops::RangeInclusive<u32> = 30..=MAX_FAILSAFE_SECONDS;

/// The longest any test may block input, in seconds.
pub const MAX_FAILSAFE_SECONDS: u32 = 600;

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            capture: Capture::Hook,
            block_keyboard: true,
            block_mouse: true,
            failsafe_seconds: 600,
            focus_passthrough: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WindowSettings {
    pub fullscreen: bool,
    pub always_on_top: bool,
    pub hide_cursor: bool,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            fullscreen: true,
            always_on_top: true,
            hide_cursor: true,
        }
    }
}

/// What an exit combo does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExitAction {
    /// End the test and return to the setup screen.
    #[default]
    StopTest,
    /// Close the app.
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExitSettings {
    pub ctrl_q: bool,
    pub alt_f4: bool,
    pub action: ExitAction,
}

impl Default for ExitSettings {
    fn default() -> Self {
        Self {
            ctrl_q: true,
            alt_f4: true,
            action: ExitAction::StopTest,
        }
    }
}

/// A colour plus a brightness percentage applied on top of it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Light {
    pub color: Rgb,
    pub brightness: f32,
}

impl Light {
    #[must_use]
    pub fn output(self) -> Rgb {
        self.color.scaled(self.brightness)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LightingSettings {
    /// Drive the keyboard LEDs through `OpenRGB`.
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    /// `OpenRGB` device name to use; `None` picks the first keyboard.
    pub device: Option<String>,
    /// Keys not yet pressed.
    pub idle: Light,
    /// Keys pressed at least once.
    pub tested: Light,
    /// Keys currently held down.
    pub held: Light,
    /// Every LED that is not a key, and where faded keys end up.
    pub background: Light,
    /// What a tested key shows once released.
    pub release: ReleaseMode,
    /// Fade length in milliseconds, clamped to [`FADE_MS_RANGE`].
    pub fade_ms: u32,
    /// Put the previous mode and colours back when the test ends.
    pub restore_on_exit: bool,
}

/// What a tested key shows after it is released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReleaseMode {
    /// Keep the "tested" colour.
    #[default]
    Stay,
    /// Fade from the "held" colour to the background over `fade_ms`.
    Fade,
}

/// Allowed fade length, in milliseconds.
pub const FADE_MS_RANGE: std::ops::RangeInclusive<u32> = 50..=10_000;

impl Default for LightingSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            host: "127.0.0.1".to_owned(),
            port: 6742,
            device: None,
            idle: Light {
                color: Rgb::WHITE,
                brightness: 1.0,
            },
            tested: Light {
                color: Rgb::GREEN,
                brightness: 10.0,
            },
            held: Light {
                color: Rgb::GREEN,
                brightness: 40.0,
            },
            background: Light {
                color: Rgb::WHITE,
                brightness: 1.0,
            },
            release: ReleaseMode::Stay,
            fade_ms: 500,
            restore_on_exit: true,
        }
    }
}

impl Settings {
    /// Clamps values coming from the UI or a hand-edited file into their valid ranges.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        let l = &mut self.lighting;
        l.fade_ms = l
            .fade_ms
            .clamp(*FADE_MS_RANGE.start(), *FADE_MS_RANGE.end());
        for light in [&mut l.idle, &mut l.tested, &mut l.held, &mut l.background] {
            light.brightness = if light.brightness.is_finite() {
                light.brightness.clamp(0.0, 100.0)
            } else {
                0.0
            };
        }
        l.host = l.host.trim().to_owned();
        if l.host.is_empty() {
            l.host = LightingSettings::default().host;
        }
        l.device = l
            .device
            .take()
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty());
        if self.input.capture == Capture::Webview {
            // Blocking needs the OS hook; a webview cannot swallow system input.
            self.input.block_keyboard = false;
            self.input.block_mouse = false;
        }
        self.hidden_devices.retain(|id| !id.trim().is_empty());
        self.hidden_devices.sort();
        self.hidden_devices.dedup();
        let l = &mut self.lighting;
        if l.port == 0 {
            l.port = LightingSettings::default().port;
        }
        let range = FAILSAFE_RANGE;
        self.input.failsafe_seconds = self
            .input
            .failsafe_seconds
            .clamp(*range.start(), *range.end());
        // Blocking with no exit combo would leave only Ctrl+Alt+Del (or the power button).
        let blocking = self.input.block_keyboard || self.input.block_mouse;
        if blocking && !self.exit.ctrl_q && !self.exit.alt_f4 {
            self.exit.ctrl_q = true;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_original_tool() {
        let s = Settings::default();
        assert_eq!(s.lighting.idle.output(), Rgb::new(3, 3, 3));
        assert_eq!(s.lighting.tested.output(), Rgb::new(0, 26, 0));
        assert!(s.input.block_keyboard && s.input.block_mouse);
        assert!(s.exit.ctrl_q && s.exit.alt_f4);
    }

    #[test]
    fn partial_json_fills_defaults() -> Result<(), serde_json::Error> {
        let s: Settings = serde_json::from_str(r#"{"input":{"blockMouse":false}}"#)?;
        assert!(!s.input.block_mouse);
        assert!(s.input.block_keyboard);
        assert_eq!(s.lighting.port, 6742);
        Ok(())
    }

    #[test]
    fn sanitize_clamps_and_disables_blocking_for_webview() {
        let mut s = Settings::default();
        s.lighting.held.brightness = f32::NAN;
        s.lighting.idle.brightness = 400.0;
        s.lighting.device = Some("  ".to_owned());
        s.input.capture = Capture::Webview;
        let s = s.sanitized();
        assert!(s.lighting.held.brightness.abs() < f32::EPSILON);
        assert!((s.lighting.idle.brightness - 100.0).abs() < f32::EPSILON);
        assert_eq!(s.lighting.device, None);
        assert!(!s.input.block_keyboard && !s.input.block_mouse);
    }

    // Regression: both exit combos could be unticked while blocking stayed on (audit #1).
    #[test]
    fn blocking_always_keeps_an_exit_combo() {
        let mut s = Settings::default();
        s.exit.ctrl_q = false;
        s.exit.alt_f4 = false;
        let s = s.sanitized();
        assert!(s.exit.ctrl_q);

        let mut s = Settings {
            exit: ExitSettings {
                ctrl_q: false,
                alt_f4: false,
                action: ExitAction::StopTest,
            },
            ..Settings::default()
        };
        s.input.block_keyboard = false;
        s.input.block_mouse = false;
        assert!(
            !s.sanitized().exit.ctrl_q,
            "no blocking, so no exit combo is needed"
        );
    }

    #[test]
    fn sanitize_fixes_port_and_failsafe() {
        let mut s = Settings::default();
        s.lighting.port = 0;
        s.input.failsafe_seconds = 1;
        let s = s.sanitized();
        assert_eq!(s.lighting.port, 6742);
        assert_eq!(s.input.failsafe_seconds, 30);
    }

    #[test]
    fn failsafe_is_capped_at_ten_minutes() {
        let mut s = Settings::default();
        s.input.failsafe_seconds = 86_400;
        assert_eq!(s.sanitized().input.failsafe_seconds, MAX_FAILSAFE_SECONDS);
        assert_eq!(MAX_FAILSAFE_SECONDS, 600);
    }
}
