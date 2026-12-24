//! State of one keyboard test: which keys are held, which have been tested, and the colours
//! that follow from that.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use crate::{
    color::Rgb,
    keys::KeyCode,
    layout::LedMapping,
    settings::{LightingSettings, ReleaseMode},
};

#[derive(Debug, Clone)]
pub struct Session {
    mapping: LedMapping,
    /// Names of every device LED, in device order (empty slots included).
    led_names: Vec<String>,
    tested: BTreeSet<KeyCode>,
    held: BTreeSet<KeyCode>,
    /// When each released key was let go (drives the fade).
    released: BTreeMap<KeyCode, Instant>,
}

impl Session {
    #[must_use]
    pub fn new(mapping: LedMapping, led_names: Vec<String>) -> Self {
        Self {
            mapping,
            led_names,
            tested: BTreeSet::new(),
            held: BTreeSet::new(),
            released: BTreeMap::new(),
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

    /// Records a key event at `now`. Returns `true` if anything visible changed.
    pub fn on_key(&mut self, code: KeyCode, down: bool, now: Instant) -> bool {
        if !self.mapping.keys.iter().any(|k| k.code == code) {
            return false;
        }
        if down {
            self.released.remove(&code);
            let newly_held = self.held.insert(code);
            let newly_tested = self.tested.insert(code);
            newly_held || newly_tested
        } else {
            let was_held = self.held.remove(&code);
            if was_held {
                self.released.insert(code, now);
            }
            was_held
        }
    }

    /// Clears progress and held keys.
    pub fn reset(&mut self) {
        self.tested.clear();
        self.held.clear();
        self.released.clear();
    }

    /// Whether any released key is still mid-fade at `now` (so more frames are needed).
    #[must_use]
    pub fn is_fading(&self, lighting: &LightingSettings, now: Instant) -> bool {
        lighting.release == ReleaseMode::Fade
            && self
                .released
                .values()
                .any(|t| now.duration_since(*t) < fade_duration(lighting))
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

    /// The colour a key shows at `now`.
    ///
    /// Held keys show `held`. A tested key then either keeps `tested` or, in fade mode, blends
    /// from `held` back to `background` over the fade time. Untested keys show `idle`.
    #[must_use]
    pub fn key_color(&self, code: KeyCode, lighting: &LightingSettings, now: Instant) -> Rgb {
        if self.held.contains(&code) {
            return lighting.held.output();
        }
        if !self.tested.contains(&code) {
            return lighting.idle.output();
        }
        match (lighting.release, self.released.get(&code)) {
            (ReleaseMode::Fade, Some(t)) => {
                let total = fade_duration(lighting).as_secs_f32();
                let progress = if total > 0.0 {
                    now.duration_since(*t).as_secs_f32() / total
                } else {
                    1.0
                };
                lighting
                    .held
                    .output()
                    .lerp(lighting.background.output(), progress)
            }
            (ReleaseMode::Fade, None) => lighting.background.output(),
            (ReleaseMode::Stay, _) => lighting.tested.output(),
        }
    }

    /// The full LED array to send to the device at `now`. LEDs that are not keys show the
    /// keyboard background; unnamed LED slots stay dark.
    #[must_use]
    pub fn led_colors(&self, lighting: &LightingSettings, now: Instant) -> Vec<Rgb> {
        let background = lighting.background.output();
        let mut colors: Vec<Rgb> = self
            .led_names
            .iter()
            .map(|n| if n.is_empty() { Rgb::BLACK } else { background })
            .collect();
        for key in &self.mapping.keys {
            if let Some(slot) = key.led.and_then(|i| colors.get_mut(i)) {
                *slot = self.key_color(key.code, lighting, now);
            }
        }
        colors
    }
}

fn fade_duration(lighting: &LightingSettings) -> Duration {
    Duration::from_millis(u64::from(lighting.fade_ms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Layout, tests::koorui_mk104};

    fn session() -> Session {
        let names = koorui_mk104();
        Session::new(LedMapping::resolve(&names, Layout::Auto), names)
    }

    fn led(name: &str) -> usize {
        koorui_mk104()
            .iter()
            .position(|n| n == name)
            .unwrap_or(usize::MAX)
    }

    #[test]
    fn pressing_marks_tested_and_release_keeps_it() {
        let mut s = session();
        let now = Instant::now();
        assert!(s.on_key(KeyCode("KeyA"), true, now));
        assert!(
            !s.on_key(KeyCode("KeyA"), true, now),
            "auto-repeat is not a change"
        );
        assert!(s.on_key(KeyCode("KeyA"), false, now));
        assert!(s.tested().contains(&KeyCode("KeyA")));
        assert!(s.held().is_empty());
        assert_eq!(s.progress(), (1, 104));
    }

    #[test]
    fn keys_missing_from_the_device_are_ignored() {
        let mut s = session();
        assert!(!s.on_key(KeyCode("MetaRight"), true, Instant::now()));
        assert_eq!(s.progress().0, 0);
    }

    #[test]
    fn led_colors_follow_state() {
        let mut s = session();
        let lighting = LightingSettings::default();
        let now = Instant::now();
        s.on_key(KeyCode("KeyA"), true, now);
        s.on_key(KeyCode("KeyA"), false, now);
        s.on_key(KeyCode("KeyQ"), true, now);
        let colors = s.led_colors(&lighting, now);
        assert_eq!(colors.len(), koorui_mk104().len());
        assert_eq!(colors[led("Key: A")], Rgb::new(0, 26, 0));
        assert_eq!(colors[led("Key: Q")], Rgb::GREEN.scaled(40.0));
        assert_eq!(colors[7], Rgb::BLACK, "unnamed slot stays dark");
        assert_eq!(
            colors[led("Key: Escape")],
            Rgb::new(3, 3, 3),
            "untested is idle"
        );
    }

    #[test]
    fn fade_mode_blends_from_held_to_background() {
        let mut s = session();
        let lighting = LightingSettings {
            release: ReleaseMode::Fade,
            fade_ms: 1000,
            ..LightingSettings::default()
        };
        let t0 = Instant::now();
        s.on_key(KeyCode("KeyA"), true, t0);
        s.on_key(KeyCode("KeyA"), false, t0);
        let held = lighting.held.output();
        let bg = lighting.background.output();
        assert_eq!(s.key_color(KeyCode("KeyA"), &lighting, t0), held);
        let mid = s.key_color(KeyCode("KeyA"), &lighting, t0 + Duration::from_millis(500));
        assert_eq!(mid, held.lerp(bg, 0.5));
        let end = t0 + Duration::from_millis(1000);
        assert_eq!(s.key_color(KeyCode("KeyA"), &lighting, end), bg);
        assert!(s.is_fading(&lighting, t0 + Duration::from_millis(999)));
        assert!(!s.is_fading(&lighting, end));
        assert!(
            s.tested().contains(&KeyCode("KeyA")),
            "a faded key still counts as tested"
        );
    }

    #[test]
    fn stay_mode_never_fades() {
        let mut s = session();
        let lighting = LightingSettings::default();
        let t0 = Instant::now();
        s.on_key(KeyCode("KeyA"), true, t0);
        s.on_key(KeyCode("KeyA"), false, t0);
        let later = t0 + Duration::from_secs(60);
        assert_eq!(
            s.key_color(KeyCode("KeyA"), &lighting, later),
            lighting.tested.output()
        );
        assert!(!s.is_fading(&lighting, t0));
    }

    #[test]
    fn non_key_leds_use_the_background() {
        let names = vec!["Key: A".to_owned(), "Logo".to_owned(), String::new()];
        let s = Session::new(LedMapping::resolve(&names, Layout::AnsiUs), names);
        let mut lighting = LightingSettings::default();
        lighting.background.color = Rgb::new(0, 0, 255);
        lighting.background.brightness = 100.0;
        let colors = s.led_colors(&lighting, Instant::now());
        assert_eq!(colors[1], Rgb::new(0, 0, 255));
        assert_eq!(colors[2], Rgb::BLACK);
    }

    #[test]
    fn completes_when_every_testable_key_was_pressed() {
        let mut s = session();
        let codes: Vec<_> = s.mapping().testable().map(|k| k.code).collect();
        for code in codes {
            s.on_key(code, true, Instant::now());
        }
        assert!(s.is_complete());
        s.reset();
        assert_eq!(s.progress().0, 0);
    }
}
