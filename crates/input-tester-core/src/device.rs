//! Generic input devices: what is plugged in, which controls it has, and test progress for
//! devices that are not keyboards (keyboards use [`crate::session::Session`]).

use std::collections::BTreeMap;

use serde::Serialize;

/// Stable identifier of one plugged-in device, unique within a run (e.g. `pad:3`, `mouse:0x1f2`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct DeviceId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum DeviceKind {
    Keyboard,
    Mouse,
    Gamepad,
    Wheel,
    Joystick,
    Other,
}

impl DeviceKind {
    /// Guesses a controller's kind from its name, for backends that report no type.
    #[must_use]
    pub fn guess_controller(name: &str, has_standard_layout: bool) -> Self {
        let n = name.to_ascii_lowercase();
        let any = |words: &[&str]| words.iter().any(|w| n.contains(w));
        if any(&[
            "wheel", "racing", "g29", "g920", "g923", "t300", "t150", "fanatec", "pedal", "shifter",
        ]) {
            Self::Wheel
        } else if any(&[
            "joystick", "flight", "hotas", "throttle", "stick", "x52", "x56", "t.16000", "warthog",
        ]) {
            Self::Joystick
        } else if has_standard_layout
            || any(&[
                "xbox",
                "xinput",
                "controller",
                "gamepad",
                "dualshock",
                "dualsense",
                "pad",
            ])
        {
            Self::Gamepad
        } else {
            Self::Other
        }
    }
}

/// Well-known USB vendor ids, for naming devices that report no product string.
#[must_use]
pub fn vendor_name(vendor_id: u16) -> Option<&'static str> {
    Some(match vendor_id {
        0x045E => "Microsoft",
        0x046D => "Logitech",
        0x1038 => "SteelSeries",
        0x1532 => "Razer",
        0x1B1C => "Corsair",
        0x0951 | 0x03F0 => "HyperX",
        0x3434 => "Keychron",
        0x320F => "Glorious",
        0x1E7D => "ROCCAT",
        0x093A => "Pixart",
        0x258A => "SINO WEALTH",
        0x054C => "Sony",
        0x057E => "Nintendo",
        0x044F => "Thrustmaster",
        0x0EB7 => "Fanatec",
        0x231D => "VKB",
        0x06A3 => "Saitek",
        0x0738 => "Mad Catz",
        _ => return None,
    })
}

/// `VID_xxxx` / `PID_xxxx` from a device path like `\\?\HID#VID_046D&PID_C092&MI_00#…`.
#[must_use]
pub fn usb_ids(path: &str) -> (Option<u16>, Option<u16>) {
    let upper = path.to_ascii_uppercase();
    let hex_after = |tag: &str| {
        let start = upper.find(tag)? + tag.len();
        u16::from_str_radix(upper.get(start..start + 4)?, 16).ok()
    };
    (hex_after("VID_"), hex_after("PID_"))
}

/// Model name of a Microsoft (vendor `045E`) Xbox controller by USB/Bluetooth product id.
#[must_use]
pub fn xbox_model(product_id: u16) -> Option<&'static str> {
    Some(match product_id {
        0x0B12 | 0x0B13 => "Xbox Series X|S Controller",
        0x02EA | 0x02FD | 0x0B20 => "Xbox One S Controller",
        0x02E3 | 0x0B00 | 0x0B05 | 0x0B22 => "Xbox Elite Controller Series 2",
        0x02D1 | 0x02DD | 0x02E0 => "Xbox One Controller",
        0x0B0A | 0x0B0C => "Xbox Adaptive Controller",
        0x028E | 0x028F | 0x0719 => "Xbox 360 Controller",
        _ => return None,
    })
}

/// Decides whether a physical device with several HID interfaces is a keyboard or a mouse.
///
/// Many mice expose a keyboard interface (for macro keys) and many keyboards a mouse one, so the
/// product name decides first; otherwise any mouse interface makes it a mouse (keyboards with a
/// mouse interface nearly always say "keyboard" in their name).
#[must_use]
pub fn physical_kind(product: Option<&str>, has_mouse_interface: bool) -> DeviceKind {
    let name = product.unwrap_or_default().to_ascii_lowercase();
    if name.contains("mouse") || name.contains("rival") || name.contains("trackball") {
        DeviceKind::Mouse
    } else if name.contains("keyboard") || name.contains("kbd") {
        DeviceKind::Keyboard
    } else if has_mouse_interface {
        DeviceKind::Mouse
    } else {
        DeviceKind::Keyboard
    }
}

/// A display name for a device: its product string, else vendor + kind + product id.
#[must_use]
pub fn display_name(
    product: Option<&str>,
    kind: DeviceKind,
    vendor_id: Option<u16>,
    product_id: Option<u16>,
) -> String {
    if let Some(p) = product.map(str::trim).filter(|p| !p.is_empty()) {
        return p.to_owned();
    }
    let kind = match kind {
        DeviceKind::Mouse => "Mouse",
        _ => "Keyboard",
    };
    match (vendor_id.and_then(vendor_name), vendor_id, product_id) {
        (Some(vendor), _, Some(pid)) => format!("{vendor} {kind} ({pid:04X})"),
        (None, Some(vid), Some(pid)) => format!("{kind} ({vid:04X}:{pid:04X})"),
        _ => kind.to_owned(),
    }
}

/// What the device list shows for one device.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub kind: DeviceKind,
    pub name: String,
    /// Which backend reports it (`raw-input`, `gilrs`, `evdev`, `openrgb`, …).
    pub backend: &'static str,
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
}

/// One input change on a generic device.
#[derive(Debug, Clone, PartialEq)]
pub enum ControlEvent {
    /// A button, with its analog value where the device has one (0–1).
    Button {
        name: String,
        pressed: bool,
        value: f32,
    },
    /// An axis, normalised to −1…1 (triggers 0…1).
    Axis { name: String, value: f32 },
    /// Relative pointer movement.
    Motion { dx: i32, dy: i32 },
    /// Scroll wheel steps (positive = up / right).
    Scroll { vertical: i32, horizontal: i32 },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ButtonState {
    pub pressed: bool,
    pub value: f32,
    pub tested: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AxisState {
    pub value: f32,
    pub min_seen: f32,
    pub max_seen: f32,
    /// Runs −1…1 (a stick) rather than 0…1 (a trigger or pedal).
    pub bipolar: bool,
}

impl AxisState {
    /// An axis counts as tested once it has swept most of its range.
    const FULL_SWEEP: f32 = 0.9;

    fn at_rest(bipolar: bool) -> Self {
        Self {
            value: 0.0,
            min_seen: 0.0,
            max_seen: 0.0,
            bipolar,
        }
    }

    /// Sticks need both ends; triggers and pedals only need to reach the top.
    #[must_use]
    pub fn is_tested(&self) -> bool {
        self.max_seen >= Self::FULL_SWEEP && (!self.bipolar || self.min_seen <= -Self::FULL_SWEEP)
    }
}

/// Live state and test progress of one generic device.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceState {
    pub info: DeviceInfo,
    pub buttons: BTreeMap<String, ButtonState>,
    pub axes: BTreeMap<String, AxisState>,
    /// Accumulated pointer movement and scroll, for mice.
    pub motion: (i64, i64),
    pub scroll: (i64, i64),
}

impl DeviceState {
    /// A device with its known controls pre-listed (so progress has a fixed total).
    #[must_use]
    pub fn new(info: DeviceInfo, buttons: &[&str], axes: &[&str]) -> Self {
        let button = || ButtonState {
            pressed: false,
            value: 0.0,
            tested: false,
        };
        // Pre-listed axes are the known two-way sticks.
        let stick = || AxisState::at_rest(true);
        Self {
            info,
            buttons: buttons
                .iter()
                .map(|b| ((*b).to_owned(), button()))
                .collect(),
            axes: axes.iter().map(|a| ((*a).to_owned(), stick())).collect(),
            motion: (0, 0),
            scroll: (0, 0),
        }
    }

    /// Takes a re-announcement of the same device: new name or kind, and any controls it now
    /// lists that were not known yet. Progress on existing controls is kept.
    pub fn update(&mut self, info: DeviceInfo, buttons: &[&str], axes: &[&str]) {
        self.info = info;
        for b in buttons {
            self.buttons.entry((*b).to_owned()).or_insert(ButtonState {
                pressed: false,
                value: 0.0,
                tested: false,
            });
        }
        for a in axes {
            self.axes
                .entry((*a).to_owned())
                .or_insert(AxisState::at_rest(true));
        }
    }

    /// Applies one event; controls not seen before are added (raw devices report as they go).
    pub fn apply(&mut self, event: ControlEvent) {
        match event {
            ControlEvent::Button {
                name,
                pressed,
                value,
            } => {
                let b = self.buttons.entry(name).or_insert(ButtonState {
                    pressed: false,
                    value: 0.0,
                    tested: false,
                });
                b.pressed = pressed;
                b.value = value;
                b.tested |= pressed;
            }
            ControlEvent::Axis { name, value } => {
                let value = if value.is_finite() {
                    value.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                let a = self.axes.entry(name).or_insert(AxisState::at_rest(false));
                a.bipolar |= value < -0.05;
                a.value = value;
                a.min_seen = a.min_seen.min(value);
                a.max_seen = a.max_seen.max(value);
            }
            ControlEvent::Motion { dx, dy } => {
                self.motion.0 += i64::from(dx);
                self.motion.1 += i64::from(dy);
            }
            ControlEvent::Scroll {
                vertical,
                horizontal,
            } => {
                self.scroll.0 += i64::from(vertical);
                self.scroll.1 += i64::from(horizontal);
            }
        }
    }

    /// `(tested, total)` over buttons and axes.
    #[must_use]
    pub fn progress(&self) -> (usize, usize) {
        let done = self.buttons.values().filter(|b| b.tested).count()
            + self.axes.values().filter(|a| a.is_tested()).count();
        (done, self.buttons.len() + self.axes.len())
    }

    /// Clears test progress, keeping the control list.
    pub fn reset(&mut self) {
        for b in self.buttons.values_mut() {
            b.tested = false;
        }
        for a in self.axes.values_mut() {
            a.min_seen = a.value;
            a.max_seen = a.value;
        }
        self.motion = (0, 0);
        self.scroll = (0, 0);
    }
}

/// Buttons every standard (Xbox-layout) gamepad has.
pub const GAMEPAD_BUTTONS: &[&str] = &[
    "South",
    "East",
    "West",
    "North",
    "LeftTrigger",
    "RightTrigger",
    "LeftTrigger2",
    "RightTrigger2",
    "Select",
    "Start",
    "Mode",
    "LeftThumb",
    "RightThumb",
    "DPadUp",
    "DPadDown",
    "DPadLeft",
    "DPadRight",
];

/// Axes every standard gamepad has.
pub const GAMEPAD_AXES: &[&str] = &["LeftStickX", "LeftStickY", "RightStickX", "RightStickY"];

/// Buttons of a standard five-button mouse.
pub const MOUSE_BUTTONS: &[&str] = &["Left", "Right", "Middle", "Back", "Forward"];

#[cfg(test)]
mod tests {
    use super::*;

    fn info(kind: DeviceKind) -> DeviceInfo {
        DeviceInfo {
            id: DeviceId("t".into()),
            kind,
            name: "Test".into(),
            backend: "test",
            vendor_id: None,
            product_id: None,
        }
    }

    // Regression: a G203 mouse also exposes a keyboard interface, and a KOORUI keyboard a mouse
    // one; both were listed as extra devices of the wrong kind.
    #[test]
    fn physical_kind_prefers_the_product_name() {
        assert_eq!(
            physical_kind(Some("G203 Prodigy Gaming Mouse"), true),
            DeviceKind::Mouse
        );
        assert_eq!(
            physical_kind(Some("RGB Keyboard"), true),
            DeviceKind::Keyboard
        );
        assert_eq!(
            physical_kind(None, true),
            DeviceKind::Mouse,
            "SteelSeries Rival: no product string"
        );
        assert_eq!(physical_kind(None, false), DeviceKind::Keyboard);
    }

    #[test]
    fn parses_usb_ids_from_device_paths() {
        let p =
            r"\\?\HID#VID_046D&PID_C092&MI_00#7&2a&0&0000#{378de44c-56ef-11d1-bc8c-00a0c91405dd}";
        assert_eq!(usb_ids(p), (Some(0x046D), Some(0xC092)));
        // OpenRGB reports locations with a "HID: " prefix.
        let openrgb = r"HID: \\?\HID#VID_320F&PID_505B&MI_01&Col04#7&2d4dfd54&0&0003#{4d1e}";
        assert_eq!(usb_ids(openrgb), (Some(0x320F), Some(0x505B)));
        assert_eq!(usb_ids(r"\\?\ACPI#PNP0303#4&1d4"), (None, None));
    }

    #[test]
    fn xbox_models_by_product_id() {
        assert_eq!(
            xbox_model(0x0B13),
            Some("Xbox Series X|S Controller"),
            "Bluetooth Series X"
        );
        assert_eq!(xbox_model(0x028E), Some("Xbox 360 Controller"));
        assert_eq!(xbox_model(0x1234), None);
    }

    #[test]
    fn display_names_fall_back_to_the_vendor() {
        assert_eq!(
            display_name(Some(" RGB Keyboard "), DeviceKind::Keyboard, None, None),
            "RGB Keyboard"
        );
        assert_eq!(
            display_name(None, DeviceKind::Mouse, Some(0x1038), Some(0x184C)),
            "SteelSeries Mouse (184C)"
        );
        assert_eq!(
            display_name(None, DeviceKind::Keyboard, Some(0xABCD), Some(1)),
            "Keyboard (ABCD:0001)"
        );
    }

    #[test]
    fn guesses_controller_kinds() {
        assert_eq!(
            DeviceKind::guess_controller("Logitech G29 Driving Force", false),
            DeviceKind::Wheel
        );
        assert_eq!(
            DeviceKind::guess_controller("Thrustmaster T.16000M", false),
            DeviceKind::Joystick
        );
        assert_eq!(
            DeviceKind::guess_controller("Xbox Wireless Controller", true),
            DeviceKind::Gamepad
        );
        assert_eq!(
            DeviceKind::guess_controller("Unknown HID", false),
            DeviceKind::Other
        );
    }

    #[test]
    fn buttons_and_axes_track_progress() {
        let mut d = DeviceState::new(info(DeviceKind::Gamepad), &["South"], &["LeftStickX"]);
        assert_eq!(d.progress(), (0, 2));
        d.apply(ControlEvent::Button {
            name: "South".into(),
            pressed: true,
            value: 1.0,
        });
        d.apply(ControlEvent::Button {
            name: "South".into(),
            pressed: false,
            value: 0.0,
        });
        assert!(d.buttons["South"].tested && !d.buttons["South"].pressed);
        d.apply(ControlEvent::Axis {
            name: "LeftStickX".into(),
            value: 0.95,
        });
        assert_eq!(d.progress(), (1, 2), "a stick needs both directions");
        d.apply(ControlEvent::Axis {
            name: "LeftStickX".into(),
            value: -1.0,
        });
        assert_eq!(d.progress(), (2, 2));
        d.reset();
        assert_eq!(d.progress(), (0, 2));
    }

    #[test]
    fn unknown_controls_are_added_and_values_clamped() {
        let mut d = DeviceState::new(info(DeviceKind::Joystick), &[], &[]);
        d.apply(ControlEvent::Axis {
            name: "Throttle".into(),
            value: 4.0,
        });
        d.apply(ControlEvent::Button {
            name: "Button 12".into(),
            pressed: true,
            value: 1.0,
        });
        assert!((d.axes["Throttle"].value - 1.0).abs() < f32::EPSILON);
        assert_eq!(
            d.progress(),
            (2, 2),
            "a 0…1 axis at the top counts as swept"
        );
    }

    #[test]
    fn mouse_motion_and_scroll_accumulate() {
        let mut d = DeviceState::new(info(DeviceKind::Mouse), MOUSE_BUTTONS, &[]);
        d.apply(ControlEvent::Motion { dx: 5, dy: -3 });
        d.apply(ControlEvent::Motion { dx: 1, dy: 1 });
        d.apply(ControlEvent::Scroll {
            vertical: 2,
            horizontal: 0,
        });
        assert_eq!(d.motion, (6, -2));
        assert_eq!(d.scroll, (2, 0));
        assert_eq!(d.progress(), (0, 5));
    }
}
