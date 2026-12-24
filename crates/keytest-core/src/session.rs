//! State of one keyboard test: which keys are held, which have been tested, and the colours
//! that follow from that.

use std::collections::BTreeSet;

use crate::{color::Rgb, keys::KeyCode, layout::LedMapping, settings::LightingSettings};

#[derive(Debug, Clone)]
pub struct Session {
    mapping: LedMapping,
    /// Names of every device LED, in device order (empty slots included).
    led_names: Vec<String>,
    tested: BTreeSet<KeyCode>,
    held: BTreeSet<KeyCode>,
}

impl Session {
    #[must_use]
    pub fn new(mapping: LedMapping, led_names: Vec<String>) -> Self {
        Self {
            mapping,
            led_names,
            tested: BTreeSet::new(),
            held: BTreeSet::new(),
        }
    }

    #[must_use]
    pub fn mapping(&self) -> &LedMapping {
        &self.mapping
    }

    #[must_use]
    pub fn tested(&self) -> &BTreeSet<KeyCode> {
        &self.tested
    }

    #[must_use]
    pub fn held(&self) -> &BTreeSet<KeyCode> {
        &self.held
    }

    /// Records a key event. Returns `true` if anything visible changed.
    pub fn on_key(&mut self, code: KeyCode, down: bool) -> bool {
        if !self.mapping.keys.iter().any(|k| k.code == code) {
            return false;
        }
        if down {
            let newly_held = self.held.insert(code);
            let newly_tested = self.tested.insert(code);
            newly_held || newly_tested
        } else {
            self.held.remove(&code)
        }
    }

    /// Clears progress and held keys.
    pub fn reset(&mut self) {
        self.tested.clear();
        self.held.clear();
    }

    /// `(tested, total)` over keys the OS can report.
    #[must_use]
    pub fn progress(&self) -> (usize, usize) {
        let total = self.mapping.testable().count();
        let done = self
            .mapping
            .testable()
            .filter(|k| self.tested.contains(&k.code))
            .count();
        (done, total)
    }

    #[must_use]
    pub fn is_complete(&self) -> bool {
        let (done, total) = self.progress();
        total > 0 && done == total
    }

    /// The colour a key shows in the current state.
    #[must_use]
    pub fn key_color(&self, code: KeyCode, lighting: &LightingSettings) -> Rgb {
        if self.held.contains(&code) {
            lighting.held.output()
        } else if self.tested.contains(&code) {
            lighting.tested.output()
        } else {
            lighting.idle.output()
        }
    }

    /// The full LED array to send to the device. Unnamed LED slots stay dark.
    #[must_use]
    pub fn led_colors(&self, lighting: &LightingSettings) -> Vec<Rgb> {
        let idle = lighting.idle.output();
        let mut colors: Vec<Rgb> = self
            .led_names
            .iter()
            .map(|n| if n.is_empty() { Rgb::BLACK } else { idle })
            .collect();
        for key in &self.mapping.keys {
            if let Some(slot) = key.led.and_then(|i| colors.get_mut(i)) {
                *slot = self.key_color(key.code, lighting);
            }
        }
        colors
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Layout, tests::koorui_mk104};

    fn session() -> Session {
        let names = koorui_mk104();
        Session::new(LedMapping::resolve(&names, Layout::Auto), names)
    }

    #[test]
    fn pressing_marks_tested_and_release_keeps_it() {
        let mut s = session();
        assert!(s.on_key(KeyCode("KeyA"), true));
        assert!(
            !s.on_key(KeyCode("KeyA"), true),
            "auto-repeat is not a change"
        );
        assert!(s.on_key(KeyCode("KeyA"), false));
        assert!(s.tested().contains(&KeyCode("KeyA")));
        assert!(s.held().is_empty());
        assert_eq!(s.progress(), (1, 104));
    }

    #[test]
    fn keys_missing_from_the_device_are_ignored() {
        let mut s = session();
        assert!(!s.on_key(KeyCode("MetaRight"), true));
        assert_eq!(s.progress().0, 0);
    }

    #[test]
    fn led_colors_follow_state() {
        let mut s = session();
        let lighting = LightingSettings::default();
        let names = koorui_mk104();
        let a = names
            .iter()
            .position(|n| n == "Key: A")
            .unwrap_or(usize::MAX);
        let q = names
            .iter()
            .position(|n| n == "Key: Q")
            .unwrap_or(usize::MAX);
        s.on_key(KeyCode("KeyA"), true);
        s.on_key(KeyCode("KeyA"), false);
        s.on_key(KeyCode("KeyQ"), true);
        let colors = s.led_colors(&lighting);
        assert_eq!(colors.len(), names.len());
        assert_eq!(colors[a], Rgb::new(0, 26, 0));
        assert_eq!(colors[q], Rgb::GREEN.scaled(40.0));
        assert_eq!(colors[7], Rgb::BLACK, "unnamed slot stays dark");
        assert_eq!(
            colors[0],
            Rgb::new(3, 3, 3),
            "Escape untested is idle white"
        );
    }

    #[test]
    fn completes_when_every_testable_key_was_pressed() {
        let mut s = session();
        let codes: Vec<_> = s.mapping().testable().map(|k| k.code).collect();
        for code in codes {
            s.on_key(code, true);
        }
        assert!(s.is_complete());
        s.reset();
        assert_eq!(s.progress().0, 0);
    }
}
