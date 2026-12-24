//! Matching the physical key table against a device's `OpenRGB` LED names.

use serde::{Deserialize, Serialize};

use crate::keys::{KEYS, KeyCode, KeyDef};

/// Which legend set (and with it, which LED names and geometry) the keyboard uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    /// Pick from the LED names the device reports.
    #[default]
    Auto,
    IsoDe,
    AnsiUs,
}

impl Layout {
    /// Resolves `Auto` from the device's LED names; German boards name keys like `Ö` and `ß`.
    #[must_use]
    pub fn resolve(self, led_names: &[String]) -> Self {
        match self {
            Self::Auto => {
                let german = led_names.iter().any(|n| n == "Key: Ö" || n == "Key: ß");
                if german || led_names.is_empty() {
                    Self::IsoDe
                } else {
                    Self::AnsiUs
                }
            }
            fixed => fixed,
        }
    }

    fn led_name(self, key: &KeyDef) -> &'static str {
        match self {
            Self::IsoDe => key.de_name.unwrap_or(key.us_name),
            Self::Auto | Self::AnsiUs => key.us_name,
        }
    }

    fn rect(self, key: &KeyDef) -> Option<[f32; 4]> {
        if self != Self::AnsiUs {
            return Some(key.rect);
        }
        let [x, y, w, h] = key.rect;
        Some(match key.code.0 {
            "IntlBackslash" => return None,
            "Backslash" => [13.5, 2.5, 1.5, 1.0],
            "Enter" => [12.75, 3.5, 2.25, 1.0],
            "ShiftLeft" => [0.0, 4.5, 2.25, 1.0],
            _ => [x, y, w, h],
        })
    }
}

/// One key as the UI draws it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutKey {
    pub code: KeyCode,
    /// The `OpenRGB` LED name (also the source of the on-screen legend).
    pub name: &'static str,
    /// `[x, y, width, height]` in key units.
    pub rect: [f32; 4],
    /// Index into the device's LED array, if the device has this key.
    pub led: Option<usize>,
    pub testable: bool,
}

/// The keys of one device, resolved against the key table.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedMapping {
    pub layout: Layout,
    pub keys: Vec<LayoutKey>,
    /// Device LEDs with a name that no table key claimed.
    pub unmapped: Vec<String>,
}

impl LedMapping {
    /// Maps every table key to the device LED of the same name.
    ///
    /// With no device (`led_names` empty) the full layout is returned without LEDs, so the
    /// tester still works on screen.
    #[must_use]
    pub fn resolve(led_names: &[String], layout: Layout) -> Self {
        Self::resolve_with(led_names, layout, false)
    }

    /// Like [`Self::resolve`]; with `media`, the media keys and volume knob are drawn (and
    /// counted) even when the device has no LEDs for them.
    #[must_use]
    pub fn resolve_with(led_names: &[String], layout: Layout, media: bool) -> Self {
        let layout = layout.resolve(led_names);
        let has_device = !led_names.is_empty();
        let mut claimed = vec![false; led_names.len()];
        let mut keys = Vec::new();
        for def in KEYS {
            let Some(rect) = layout.rect(def) else {
                continue;
            };
            let name = layout.led_name(def);
            let led = led_names.iter().position(|n| n == name);
            if let Some(i) = led {
                claimed[i] = true;
            }
            // Without a device, only draw keys the OS can report (Fn would overlap Right Win).
            let draw = if def.media {
                media || led.is_some()
            } else if has_device {
                led.is_some()
            } else {
                def.is_testable()
            };
            if draw {
                keys.push(LayoutKey {
                    code: def.code,
                    name,
                    rect,
                    led,
                    testable: def.is_testable(),
                });
            }
        }
        let unmapped = led_names
            .iter()
            .zip(&claimed)
            .filter(|(name, used)| !**used && !name.is_empty())
            .map(|(name, _)| name.clone())
            .collect();
        Self {
            layout,
            keys,
            unmapped,
        }
    }

    /// The LED index for a key code, if the device has that key.
    #[must_use]
    pub fn led_of(&self, code: KeyCode) -> Option<usize> {
        self.keys
            .iter()
            .find(|k| k.code == code)
            .and_then(|k| k.led)
    }

    /// Keys that can be tested (present and reported by the OS).
    pub fn testable(&self) -> impl Iterator<Item = &LayoutKey> {
        self.keys.iter().filter(|k| k.testable)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The exact LED names a KOORUI MK104 (German) reports, including its empty slots.
    pub(crate) fn koorui_mk104() -> Vec<String> {
        [
            "Key: Escape",
            "Key: ^",
            "Key: Tab",
            "Key: Caps Lock",
            "Key: Left Shift",
            "Key: Left Control",
            "Key: Num Lock",
            "",
            "Key: F1",
            "Key: 1",
            "Key: Q",
            "Key: A",
            "Key: \\ (ISO)",
            "Key: Left Windows",
            "Key: Number Pad /",
            "",
            "Key: F2",
            "Key: 2",
            "Key: W",
            "Key: S",
            "Key: Y",
            "Key: Left Alt",
            "Key: Number Pad *",
            "",
            "Key: F3",
            "Key: 3",
            "Key: E",
            "Key: D",
            "Key: X",
            "",
            "Key: Number Pad -",
            "",
            "Key: F4",
            "Key: 4",
            "Key: R",
            "Key: F",
            "Key: C",
            "",
            "Key: Number Pad 7",
            "",
            "Key: F5",
            "Key: 5",
            "Key: T",
            "Key: G",
            "Key: V",
            "Key: Space",
            "Key: Number Pad 8",
            "",
            "Key: F6",
            "Key: 6",
            "Key: Z",
            "Key: H",
            "Key: B",
            "",
            "Key: Number Pad 9",
            "",
            "Key: F7",
            "Key: 7",
            "Key: U",
            "Key: J",
            "Key: N",
            "",
            "Key: Number Pad 4",
            "",
            "Key: F8",
            "Key: 8",
            "Key: I",
            "Key: K",
            "Key: M",
            "",
            "Key: Number Pad 5",
            "",
            "Key: F9",
            "Key: 9",
            "Key: O",
            "Key: L",
            "Key: ,",
            "Key: Right Alt",
            "Key: Number Pad 6",
            "",
            "Key: F10",
            "Key: 0",
            "Key: P",
            "Key: Ö",
            "Key: .",
            "Key: Right Fn",
            "Key: Number Pad +",
            "",
            "Key: F11",
            "Key: ß",
            "Key: Ü",
            "Key: Ä",
            "Key: -",
            "Key: Menu",
            "Key: Number Pad 2",
            "",
            "Key: F12",
            "Key: Dead Acute",
            "Key: +",
            "",
            "",
            "Key: Right Control",
            "Key: Number Pad 3",
            "",
            "Key: Print Screen",
            "Key: Backspace",
            "Key: #",
            "Key: Enter (ISO)",
            "Key: Right Shift",
            "Key: Left Arrow",
            "Key: Number Pad 0",
            "",
            "Key: Scroll Lock",
            "Key: Insert",
            "Key: Delete",
            "Key: Page Up",
            "Key: Up Arrow",
            "Key: Down Arrow",
            "Key: Number Pad .",
            "",
            "Key: Pause/Break",
            "Key: Home",
            "Key: End",
            "Key: Page Down",
            "Key: Number Pad 1",
            "Key: Right Arrow",
            "Key: Number Pad Enter",
            "",
        ]
        .into_iter()
        .map(String::from)
        .collect()
    }

    #[test]
    fn koorui_mk104_maps_completely() {
        let names = koorui_mk104();
        let map = LedMapping::resolve(&names, Layout::Auto);
        assert_eq!(map.layout, Layout::IsoDe);
        assert!(map.unmapped.is_empty(), "unmapped: {:?}", map.unmapped);
        assert_eq!(map.keys.len(), 105);
        assert_eq!(map.testable().count(), 104);
    }

    #[test]
    fn german_y_and_z_follow_position_not_label() {
        let names = koorui_mk104();
        let map = LedMapping::resolve(&names, Layout::Auto);
        let led = |code| map.led_of(KeyCode(code)).map(|i| names[i].as_str());
        assert_eq!(led("KeyY"), Some("Key: Z"));
        assert_eq!(led("KeyZ"), Some("Key: Y"));
        assert_eq!(led("Slash"), Some("Key: -"));
    }

    #[test]
    fn without_device_the_full_layout_is_drawn() {
        let map = LedMapping::resolve(&[], Layout::AnsiUs);
        assert!(map.keys.iter().all(|k| k.led.is_none() && k.testable));
        assert!(map.keys.iter().all(|k| k.code.0 != "IntlBackslash"));
        assert_eq!(map.keys.len(), 104);
    }

    #[test]
    fn media_keys_are_drawn_without_leds_when_enabled() {
        let names = koorui_mk104();
        let map = LedMapping::resolve_with(&names, Layout::Auto, true);
        assert_eq!(
            map.testable().count(),
            110,
            "104 keys + 3 media + volume down/click/up"
        );
        let knob = map.keys.iter().find(|k| k.code.0 == "MediaPlayPause");
        assert!(knob.is_some_and(|k| k.led.is_none() && k.testable));
        assert_eq!(
            LedMapping::resolve(&names, Layout::Auto).testable().count(),
            104
        );
    }
}
