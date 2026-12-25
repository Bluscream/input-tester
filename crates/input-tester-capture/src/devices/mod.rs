//! Device discovery and per-device input for everything that is not handled by the keyboard
//! hook: mice, gamepads, wheels, joysticks — plus a list of the keyboards themselves.
//!
//! Sources:
//! - Controllers on every platform: `gilrs` (Windows: Windows.Gaming.Input for DirectInput-style
//!   HID wheels and joysticks; Linux: evdev).
//! - Windows Xbox pads: `XInput` (Windows.Gaming.Input delivered no readings for them).
//! - Windows keyboards and mice: Raw Input (device list, hotplug, per-mouse events).
//! - Linux keyboards and mice: the evdev input backend (device list, hotplug, per-mouse events).

#[cfg(target_os = "linux")]
pub(crate) mod evdev;
mod gamepads;
#[cfg(windows)]
mod raw_input;
#[cfg(windows)]
mod xinput;

use std::sync::mpsc::Sender;

use input_tester_core::device::{ControlEvent, DeviceId, DeviceInfo};

#[derive(Debug, Clone, PartialEq)]
pub enum DeviceEvent {
    /// A device appeared; `buttons`/`axes` are the controls it is known to have up front.
    Added {
        info: DeviceInfo,
        buttons: Vec<&'static str>,
        axes: Vec<&'static str>,
    },
    Removed(DeviceId),
    Input(DeviceId, ControlEvent),
    /// Mouse input from a device that is not listed (a remapper's virtual device re-emitting a
    /// grabbed real mouse): it counts for the selected device if that is a mouse.
    Unattributed(ControlEvent),
}

/// Running device monitors. Dropping it stops them.
pub struct DeviceMonitor {
    _gamepads: gamepads::Monitor,
    #[cfg(windows)]
    _raw: Option<raw_input::Monitor>,
    #[cfg(windows)]
    _xinput: xinput::Monitor,
    #[cfg(target_os = "linux")]
    _evdev: evdev::Monitor,
}

impl DeviceMonitor {
    /// Starts every monitor available on this platform. A monitor that fails to start is
    /// logged and skipped; the others still run.
    ///
    /// On Linux, keyboards and mice come from the input hook's evdev readers, so they are only
    /// listed while the hook runs (not in webview capture mode).
    #[must_use]
    pub fn start(sink: &Sender<DeviceEvent>) -> Self {
        Self {
            _gamepads: gamepads::Monitor::start(sink.clone()),
            #[cfg(windows)]
            _raw: raw_input::Monitor::start(sink.clone())
                .inspect_err(|e| tracing::warn!("raw input unavailable: {e}"))
                .ok(),
            #[cfg(windows)]
            _xinput: xinput::Monitor::start(sink.clone()),
            #[cfg(target_os = "linux")]
            _evdev: evdev::Monitor::start(sink.clone()),
        }
    }
}
