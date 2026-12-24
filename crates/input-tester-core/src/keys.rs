//! The physical key table: one row per key position on a full-size ISO/ANSI keyboard.

use serde::Serialize;

/// A physical key position, named by its W3C `KeyboardEvent.code` (e.g. `KeyQ`, `IntlBackslash`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct KeyCode(pub &'static str);

/// One physical key: how each OS reports it, what `OpenRGB` calls its LED, and where it sits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyDef {
    pub code: KeyCode,
    /// Windows set-1 scan code and the `LLKHF_EXTENDED` flag; `None` if the OS never sees it.
    pub win: Option<(u16, bool)>,
    /// Linux evdev `KEY_*` code; `None` if the OS never sees it.
    pub evdev: Option<u16>,
    /// `OpenRGB` LED name on US-labelled boards.
    pub us_name: &'static str,
    /// `OpenRGB` LED name on German-labelled boards, where it differs.
    pub de_name: Option<&'static str>,
    /// Position and size in key units (1u = one alphanumeric key), ISO geometry.
    pub rect: [f32; 4],
    /// A media key: drawn even when the device has no LED for it, if media keys are enabled.
    pub media: bool,
}

impl KeyDef {
    /// Whether the operating system can report this key at all (Fn usually cannot).
    #[must_use]
    pub fn is_testable(&self) -> bool {
        self.win.is_some() || self.evdev.is_some()
    }
}

/// A media key (extended scan code; identified by virtual key on Windows, see `from_windows`).
const fn media(
    code: &'static str,
    scan: u16,
    ev: u16,
    name: &'static str,
    rect: [f32; 4],
) -> KeyDef {
    KeyDef {
        media: true,
        ..k(code, Some((scan, true)), Some(ev), (name, None), rect)
    }
}

const fn k(
    code: &'static str,
    win: Option<(u16, bool)>,
    evdev: Option<u16>,
    names: (&'static str, Option<&'static str>),
    rect: [f32; 4],
) -> KeyDef {
    KeyDef {
        code: KeyCode(code),
        win,
        evdev,
        us_name: names.0,
        de_name: names.1,
        rect,
        media: false,
    }
}

/// A plain key: scan code equals the evdev code, not extended, 1u wide.
const fn p(code: &'static str, scan: u16, name: &'static str, x: f32, y: f32) -> KeyDef {
    k(
        code,
        Some((scan, false)),
        Some(scan),
        (name, None),
        [x, y, 1.0, 1.0],
    )
}

/// An extended key (E0-prefixed on Windows) with its separate evdev code, 1u wide.
const fn e(code: &'static str, scan: u16, ev: u16, name: &'static str, x: f32, y: f32) -> KeyDef {
    k(
        code,
        Some((scan, true)),
        Some(ev),
        (name, None),
        [x, y, 1.0, 1.0],
    )
}

/// A plain key whose label differs between US and German boards.
const fn d(
    code: &'static str,
    scan: u16,
    us: &'static str,
    de: &'static str,
    xy: [f32; 2],
) -> KeyDef {
    k(
        code,
        Some((scan, false)),
        Some(scan),
        (us, Some(de)),
        [xy[0], xy[1], 1.0, 1.0],
    )
}

const R0: f32 = 0.0;
const R1: f32 = 1.5;
const R2: f32 = 2.5;
const R3: f32 = 3.5;
const R4: f32 = 4.5;
const R5: f32 = 5.5;
const NAV: f32 = 15.25;
const PAD: f32 = 18.5;

/// Every key position the tester knows about.
pub static KEYS: &[KeyDef] = &[
    // Function row
    p("Escape", 0x01, "Key: Escape", 0.0, R0),
    p("F1", 0x3B, "Key: F1", 2.0, R0),
    p("F2", 0x3C, "Key: F2", 3.0, R0),
    p("F3", 0x3D, "Key: F3", 4.0, R0),
    p("F4", 0x3E, "Key: F4", 5.0, R0),
    p("F5", 0x3F, "Key: F5", 6.5, R0),
    p("F6", 0x40, "Key: F6", 7.5, R0),
    p("F7", 0x41, "Key: F7", 8.5, R0),
    p("F8", 0x42, "Key: F8", 9.5, R0),
    p("F9", 0x43, "Key: F9", 11.0, R0),
    p("F10", 0x44, "Key: F10", 12.0, R0),
    p("F11", 0x57, "Key: F11", 13.0, R0),
    p("F12", 0x58, "Key: F12", 14.0, R0),
    e("PrintScreen", 0x37, 99, "Key: Print Screen", NAV, R0),
    p("ScrollLock", 0x46, "Key: Scroll Lock", NAV + 1.0, R0),
    k(
        "Pause",
        Some((0x45, false)),
        Some(119),
        ("Key: Pause/Break", None),
        [NAV + 2.0, R0, 1.0, 1.0],
    ),
    // Media keys and volume knob, above the number pad (knob click = play/pause)
    media(
        "MediaTrackPrevious",
        0x10,
        165,
        "Key: Media Previous",
        [PAD, R0, 0.7, 1.0],
    ),
    media(
        "MediaStop",
        0x24,
        166,
        "Key: Media Stop",
        [PAD + 0.75, R0, 0.7, 1.0],
    ),
    media(
        "MediaTrackNext",
        0x19,
        163,
        "Key: Media Next",
        [PAD + 1.5, R0, 0.7, 1.0],
    ),
    media(
        "AudioVolumeDown",
        0x2E,
        114,
        "Key: Media Volume -",
        [PAD + 2.35, R0, 0.45, 1.0],
    ),
    media(
        "MediaPlayPause",
        0x22,
        164,
        "Key: Media Play/Pause",
        [PAD + 2.85, R0, 0.8, 1.0],
    ),
    media(
        "AudioVolumeUp",
        0x30,
        115,
        "Key: Media Volume +",
        [PAD + 3.7, R0, 0.45, 1.0],
    ),
    // Number row
    d("Backquote", 0x29, "Key: `", "Key: ^", [0.0, R1]),
    p("Digit1", 0x02, "Key: 1", 1.0, R1),
    p("Digit2", 0x03, "Key: 2", 2.0, R1),
    p("Digit3", 0x04, "Key: 3", 3.0, R1),
    p("Digit4", 0x05, "Key: 4", 4.0, R1),
    p("Digit5", 0x06, "Key: 5", 5.0, R1),
    p("Digit6", 0x07, "Key: 6", 6.0, R1),
    p("Digit7", 0x08, "Key: 7", 7.0, R1),
    p("Digit8", 0x09, "Key: 8", 8.0, R1),
    p("Digit9", 0x0A, "Key: 9", 9.0, R1),
    p("Digit0", 0x0B, "Key: 0", 10.0, R1),
    d("Minus", 0x0C, "Key: -", "Key: ß", [11.0, R1]),
    d("Equal", 0x0D, "Key: =", "Key: Dead Acute", [12.0, R1]),
    k(
        "Backspace",
        Some((0x0E, false)),
        Some(14),
        ("Key: Backspace", None),
        [13.0, R1, 2.0, 1.0],
    ),
    e("Insert", 0x52, 110, "Key: Insert", NAV, R1),
    e("Home", 0x47, 102, "Key: Home", NAV + 1.0, R1),
    e("PageUp", 0x49, 104, "Key: Page Up", NAV + 2.0, R1),
    k(
        "NumLock",
        Some((0x45, true)),
        Some(69),
        ("Key: Num Lock", None),
        [PAD, R1, 1.0, 1.0],
    ),
    e("NumpadDivide", 0x35, 98, "Key: Number Pad /", PAD + 1.0, R1),
    p("NumpadMultiply", 0x37, "Key: Number Pad *", PAD + 2.0, R1),
    p("NumpadSubtract", 0x4A, "Key: Number Pad -", PAD + 3.0, R1),
    // Top letter row
    k(
        "Tab",
        Some((0x0F, false)),
        Some(15),
        ("Key: Tab", None),
        [0.0, R2, 1.5, 1.0],
    ),
    p("KeyQ", 0x10, "Key: Q", 1.5, R2),
    p("KeyW", 0x11, "Key: W", 2.5, R2),
    p("KeyE", 0x12, "Key: E", 3.5, R2),
    p("KeyR", 0x13, "Key: R", 4.5, R2),
    p("KeyT", 0x14, "Key: T", 5.5, R2),
    d("KeyY", 0x15, "Key: Y", "Key: Z", [6.5, R2]),
    p("KeyU", 0x16, "Key: U", 7.5, R2),
    p("KeyI", 0x17, "Key: I", 8.5, R2),
    p("KeyO", 0x18, "Key: O", 9.5, R2),
    p("KeyP", 0x19, "Key: P", 10.5, R2),
    d("BracketLeft", 0x1A, "Key: [", "Key: Ü", [11.5, R2]),
    d("BracketRight", 0x1B, "Key: ]", "Key: +", [12.5, R2]),
    k(
        "Enter",
        Some((0x1C, false)),
        Some(28),
        ("Key: Enter", Some("Key: Enter (ISO)")),
        [13.75, R2, 1.25, 2.0],
    ),
    e("Delete", 0x53, 111, "Key: Delete", NAV, R2),
    e("End", 0x4F, 107, "Key: End", NAV + 1.0, R2),
    e("PageDown", 0x51, 109, "Key: Page Down", NAV + 2.0, R2),
    p("Numpad7", 0x47, "Key: Number Pad 7", PAD, R2),
    p("Numpad8", 0x48, "Key: Number Pad 8", PAD + 1.0, R2),
    p("Numpad9", 0x49, "Key: Number Pad 9", PAD + 2.0, R2),
    k(
        "NumpadAdd",
        Some((0x4E, false)),
        Some(78),
        ("Key: Number Pad +", None),
        [PAD + 3.0, R2, 1.0, 2.0],
    ),
    // Home row
    k(
        "CapsLock",
        Some((0x3A, false)),
        Some(58),
        ("Key: Caps Lock", None),
        [0.0, R3, 1.75, 1.0],
    ),
    p("KeyA", 0x1E, "Key: A", 1.75, R3),
    p("KeyS", 0x1F, "Key: S", 2.75, R3),
    p("KeyD", 0x20, "Key: D", 3.75, R3),
    p("KeyF", 0x21, "Key: F", 4.75, R3),
    p("KeyG", 0x22, "Key: G", 5.75, R3),
    p("KeyH", 0x23, "Key: H", 6.75, R3),
    p("KeyJ", 0x24, "Key: J", 7.75, R3),
    p("KeyK", 0x25, "Key: K", 8.75, R3),
    p("KeyL", 0x26, "Key: L", 9.75, R3),
    d("Semicolon", 0x27, "Key: ;", "Key: Ö", [10.75, R3]),
    d("Quote", 0x28, "Key: '", "Key: Ä", [11.75, R3]),
    d("Backslash", 0x2B, "Key: \\ (ANSI)", "Key: #", [12.75, R3]),
    p("Numpad4", 0x4B, "Key: Number Pad 4", PAD, R3),
    p("Numpad5", 0x4C, "Key: Number Pad 5", PAD + 1.0, R3),
    p("Numpad6", 0x4D, "Key: Number Pad 6", PAD + 2.0, R3),
    // Bottom letter row
    k(
        "ShiftLeft",
        Some((0x2A, false)),
        Some(42),
        ("Key: Left Shift", None),
        [0.0, R4, 1.25, 1.0],
    ),
    k(
        "IntlBackslash",
        Some((0x56, false)),
        Some(86),
        ("Key: \\ (ISO)", None),
        [1.25, R4, 1.0, 1.0],
    ),
    d("KeyZ", 0x2C, "Key: Z", "Key: Y", [2.25, R4]),
    p("KeyX", 0x2D, "Key: X", 3.25, R4),
    p("KeyC", 0x2E, "Key: C", 4.25, R4),
    p("KeyV", 0x2F, "Key: V", 5.25, R4),
    p("KeyB", 0x30, "Key: B", 6.25, R4),
    p("KeyN", 0x31, "Key: N", 7.25, R4),
    p("KeyM", 0x32, "Key: M", 8.25, R4),
    p("Comma", 0x33, "Key: ,", 9.25, R4),
    p("Period", 0x34, "Key: .", 10.25, R4),
    d("Slash", 0x35, "Key: /", "Key: -", [11.25, R4]),
    k(
        "ShiftRight",
        Some((0x36, false)),
        Some(54),
        ("Key: Right Shift", None),
        [12.25, R4, 2.75, 1.0],
    ),
    e("ArrowUp", 0x48, 103, "Key: Up Arrow", NAV + 1.0, R4),
    p("Numpad1", 0x4F, "Key: Number Pad 1", PAD, R4),
    p("Numpad2", 0x50, "Key: Number Pad 2", PAD + 1.0, R4),
    p("Numpad3", 0x51, "Key: Number Pad 3", PAD + 2.0, R4),
    k(
        "NumpadEnter",
        Some((0x1C, true)),
        Some(96),
        ("Key: Number Pad Enter", None),
        [PAD + 3.0, R4, 1.0, 2.0],
    ),
    // Space row
    k(
        "ControlLeft",
        Some((0x1D, false)),
        Some(29),
        ("Key: Left Control", None),
        [0.0, R5, 1.25, 1.0],
    ),
    k(
        "MetaLeft",
        Some((0x5B, true)),
        Some(125),
        ("Key: Left Windows", None),
        [1.25, R5, 1.25, 1.0],
    ),
    k(
        "AltLeft",
        Some((0x38, false)),
        Some(56),
        ("Key: Left Alt", None),
        [2.5, R5, 1.25, 1.0],
    ),
    k(
        "Space",
        Some((0x39, false)),
        Some(57),
        ("Key: Space", None),
        [3.75, R5, 6.25, 1.0],
    ),
    k(
        "AltRight",
        Some((0x38, true)),
        Some(100),
        ("Key: Right Alt", None),
        [10.0, R5, 1.25, 1.0],
    ),
    k(
        "MetaRight",
        Some((0x5C, true)),
        Some(126),
        ("Key: Right Windows", None),
        [11.25, R5, 1.25, 1.0],
    ),
    k(
        "Fn",
        None,
        None,
        ("Key: Right Fn", None),
        [11.25, R5, 1.25, 1.0],
    ),
    k(
        "ContextMenu",
        Some((0x5D, true)),
        Some(127),
        ("Key: Menu", None),
        [12.5, R5, 1.25, 1.0],
    ),
    k(
        "ControlRight",
        Some((0x1D, true)),
        Some(97),
        ("Key: Right Control", None),
        [13.75, R5, 1.25, 1.0],
    ),
    e("ArrowLeft", 0x4B, 105, "Key: Left Arrow", NAV, R5),
    e("ArrowDown", 0x50, 108, "Key: Down Arrow", NAV + 1.0, R5),
    e("ArrowRight", 0x4D, 106, "Key: Right Arrow", NAV + 2.0, R5),
    k(
        "Numpad0",
        Some((0x52, false)),
        Some(82),
        ("Key: Number Pad 0", None),
        [PAD, R5, 2.0, 1.0],
    ),
    p("NumpadDecimal", 0x53, "Key: Number Pad .", PAD + 2.0, R5),
];

/// Windows virtual-key codes whose scan codes are unreliable in low-level hooks.
const VK_PAUSE: u32 = 0x13;
const VK_NUMLOCK: u32 = 0x90;
const VK_LSHIFT: u32 = 0xA0;
const VK_RSHIFT: u32 = 0xA1;

/// The `LLKHF_EXTENDED` scan code Windows reports for the phantom Ctrl that `AltGr` sends.
pub const ALTGR_PHANTOM_CTRL_SCAN: u32 = 0x21D;

/// Looks up a key from a Windows low-level keyboard hook event.
#[must_use]
pub fn from_windows(vk: u32, scan: u32, extended: bool) -> Option<&'static KeyDef> {
    match vk {
        VK_PAUSE => return by_code("Pause"),
        VK_NUMLOCK => return by_code("NumLock"),
        // Low-level hooks have been seen to flag Right Shift as extended; the VK is unambiguous.
        VK_RSHIFT => return by_code("ShiftRight"),
        // With NumLock on and Shift held, Windows wraps each number-pad key in a fake
        // Left Shift release/press flagged extended (E0 AA / E0 2A); a real Left Shift is
        // never extended. Ignoring them keeps Shift held as the user holds it.
        VK_LSHIFT if extended => return None,
        VK_LSHIFT => return by_code("ShiftLeft"),
        // Media keys often arrive with scan code 0 (consumer-control reports); the VK is reliable.
        0xB1 => return by_code("MediaTrackPrevious"),
        0xB2 => return by_code("MediaStop"),
        0xB0 => return by_code("MediaTrackNext"),
        0xB3 => return by_code("MediaPlayPause"),
        0xAE => return by_code("AudioVolumeDown"),
        0xAF => return by_code("AudioVolumeUp"),
        _ => {}
    }
    if scan == ALTGR_PHANTOM_CTRL_SCAN {
        return None;
    }
    let scan = u16::try_from(scan).ok()?;
    KEYS.iter().find(|key| key.win == Some((scan, extended)))
}

/// Looks up a key from a Linux evdev `KEY_*` code.
#[must_use]
pub fn from_evdev(code: u16) -> Option<&'static KeyDef> {
    KEYS.iter().find(|key| key.evdev == Some(code))
}

/// Looks up a key by its `KeyboardEvent.code` name.
#[must_use]
pub fn by_code(code: &str) -> Option<&'static KeyDef> {
    KEYS.iter().find(|key| key.code.0 == code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn codes_and_os_codes_are_unique() {
        let mut codes = HashSet::new();
        let mut win = HashSet::new();
        let mut evdev = HashSet::new();
        for key in KEYS {
            assert!(codes.insert(key.code), "duplicate code {:?}", key.code);
            if let Some(w) = key.win {
                assert!(
                    win.insert(w),
                    "duplicate windows scan {w:?} on {:?}",
                    key.code
                );
            }
            if let Some(ev) = key.evdev {
                assert!(evdev.insert(ev), "duplicate evdev {ev} on {:?}", key.code);
            }
        }
    }

    #[test]
    fn windows_lookup_distinguishes_extended_keys() {
        assert_eq!(
            from_windows(0x0D, 0x1C, false).map(|k| k.code.0),
            Some("Enter")
        );
        assert_eq!(
            from_windows(0x0D, 0x1C, true).map(|k| k.code.0),
            Some("NumpadEnter")
        );
        assert_eq!(
            from_windows(0x26, 0x48, true).map(|k| k.code.0),
            Some("ArrowUp")
        );
        assert_eq!(
            from_windows(0x68, 0x48, false).map(|k| k.code.0),
            Some("Numpad8")
        );
    }

    #[test]
    fn windows_lookup_uses_virtual_key_for_pause_and_numlock() {
        assert_eq!(
            from_windows(VK_PAUSE, 0x1D, false).map(|k| k.code.0),
            Some("Pause")
        );
        assert_eq!(
            from_windows(VK_NUMLOCK, 0x45, false).map(|k| k.code.0),
            Some("NumLock")
        );
    }

    // Regression (audit #4): Right Shift must resolve whether or not the extended flag is set.
    #[test]
    fn right_shift_resolves_with_either_extended_flag() {
        for extended in [false, true] {
            assert_eq!(
                from_windows(VK_RSHIFT, 0x36, extended).map(|k| k.code.0),
                Some("ShiftRight")
            );
        }
    }

    // Regression: Shift+number pad with NumLock on must not drop Shift (fake E0 2A / E0 AA).
    #[test]
    fn fake_numpad_shift_is_ignored() {
        assert_eq!(from_windows(VK_LSHIFT, 0x2A, true).map(|k| k.code.0), None);
        assert_eq!(
            from_windows(VK_LSHIFT, 0x2A, false).map(|k| k.code.0),
            Some("ShiftLeft")
        );
    }

    // Regression: AltGr on German layouts injects a Left Control press with this scan code,
    // which previously marked Left Control as tested without it being pressed.
    #[test]
    fn altgr_phantom_ctrl_is_ignored() {
        assert_eq!(from_windows(0xA2, ALTGR_PHANTOM_CTRL_SCAN, false), None);
    }

    #[test]
    fn evdev_lookup() {
        assert_eq!(from_evdev(16).map(|k| k.code.0), Some("KeyQ"));
        assert_eq!(from_evdev(100).map(|k| k.code.0), Some("AltRight"));
        assert_eq!(from_evdev(86).map(|k| k.code.0), Some("IntlBackslash"));
    }

    #[test]
    fn media_keys_resolve_by_virtual_key_even_without_scan_code() {
        assert_eq!(
            from_windows(0xB3, 0, false).map(|k| k.code.0),
            Some("MediaPlayPause")
        );
        assert_eq!(
            from_windows(0xAF, 0, true).map(|k| k.code.0),
            Some("AudioVolumeUp")
        );
        assert_eq!(from_evdev(163).map(|k| k.code.0), Some("MediaTrackNext"));
    }

    #[test]
    fn fn_key_is_not_testable() {
        assert!(by_code("Fn").is_some_and(|k| !k.is_testable()));
        assert!(by_code("KeyQ").is_some_and(KeyDef::is_testable));
    }
}
