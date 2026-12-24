//! Exit-combo detection from the raw key stream.
//!
//! Backends that swallow keys cannot ask the OS whether Ctrl or Alt is held: a swallowed key
//! never updates the OS key state. So modifier state is tracked here, from the same events.

use crate::{keys::KeyCode, settings::ExitSettings};

/// Which exit combos are active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitCombos {
    pub ctrl_q: bool,
    pub alt_f4: bool,
}

impl From<&ExitSettings> for ExitCombos {
    fn from(s: &ExitSettings) -> Self {
        Self {
            ctrl_q: s.ctrl_q,
            alt_f4: s.alt_f4,
        }
    }
}

/// A completed test shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combo {
    /// End the test: Ctrl+Q / Alt+F4 (if enabled) or Alt+E.
    Exit,
    /// Skip the device under test: Alt+S.
    Skip,
    /// Reset the progress of the device under test: Alt+R.
    Reset,
}

#[derive(Debug, Default, Clone)]
pub struct ComboDetector {
    ctrl: [bool; 2],
    alt: [bool; 2],
}

impl ComboDetector {
    /// A detector with no modifiers held (usable in `static` initializers).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            ctrl: [false; 2],
            alt: [false; 2],
        }
    }

    /// Feeds one key event; returns the shortcut it completes, if any.
    ///
    /// `code` is `None` for keys the table does not know, including `AltGr`'s phantom Ctrl,
    /// which must not count as Ctrl (`AltGr`+Q types `@` on German layouts). Alt+S/R/E use the
    /// left Alt only: Right Alt is `AltGr` there, and `AltGr`+E types `€`.
    pub fn on_key(
        &mut self,
        code: Option<KeyCode>,
        down: bool,
        combos: ExitCombos,
    ) -> Option<Combo> {
        let KeyCode(code) = code?;
        let left_alt = self.alt[0];
        match code {
            "ControlLeft" => self.ctrl[0] = down,
            "ControlRight" => self.ctrl[1] = down,
            "AltLeft" => self.alt[0] = down,
            "AltRight" => self.alt[1] = down,
            "KeyQ" if down && combos.ctrl_q && self.ctrl.contains(&true) => {
                return Some(Combo::Exit);
            }
            "F4" if down && combos.alt_f4 && self.alt.contains(&true) => return Some(Combo::Exit),
            "KeyE" if down && left_alt => return Some(Combo::Exit),
            "KeyS" if down && left_alt => return Some(Combo::Skip),
            "KeyR" if down && left_alt => return Some(Combo::Reset),
            _ => {}
        }
        None
    }

    /// Forgets all held modifiers (e.g. when a test starts).
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: ExitCombos = ExitCombos {
        ctrl_q: true,
        alt_f4: true,
    };

    /// Whether the events complete an exit combo.
    fn feed(d: &mut ComboDetector, events: &[(Option<&'static str>, bool)], c: ExitCombos) -> bool {
        first(d, events, c) == Some(Combo::Exit)
    }

    /// The first shortcut the events complete.
    fn first(
        d: &mut ComboDetector,
        events: &[(Option<&'static str>, bool)],
        c: ExitCombos,
    ) -> Option<Combo> {
        events
            .iter()
            .find_map(|&(code, down)| d.on_key(code.map(KeyCode), down, c))
    }

    #[test]
    fn alt_s_r_e_skip_reset_and_end() {
        for (key, combo) in [
            ("KeyS", Combo::Skip),
            ("KeyR", Combo::Reset),
            ("KeyE", Combo::Exit),
        ] {
            let mut d = ComboDetector::default();
            assert_eq!(
                first(&mut d, &[(Some("AltLeft"), true), (Some(key), true)], ALL),
                Some(combo)
            );
        }
        // Not configurable: they work with Ctrl+Q and Alt+F4 both off.
        let none = ExitCombos {
            ctrl_q: false,
            alt_f4: false,
        };
        let mut d = ComboDetector::default();
        assert_eq!(
            first(
                &mut d,
                &[(Some("AltLeft"), true), (Some("KeyE"), true)],
                none
            ),
            Some(Combo::Exit)
        );
    }

    // AltGr+E types € on German layouts; it must not end the test (nor AltGr+S/R act).
    #[test]
    fn altgr_letters_are_not_shortcuts() {
        for key in ["KeyE", "KeyS", "KeyR"] {
            let mut d = ComboDetector::default();
            let ev = [(None, true), (Some("AltRight"), true), (Some(key), true)];
            assert_eq!(first(&mut d, &ev, ALL), None, "AltGr+{key}");
        }
    }

    #[test]
    fn ctrl_q_and_alt_f4_trigger() {
        let mut d = ComboDetector::default();
        assert!(feed(
            &mut d,
            &[(Some("ControlLeft"), true), (Some("KeyQ"), true)],
            ALL
        ));
        let mut d = ComboDetector::default();
        assert!(feed(
            &mut d,
            &[(Some("AltLeft"), true), (Some("F4"), true)],
            ALL
        ));
    }

    #[test]
    fn released_modifier_does_not_trigger() {
        let mut d = ComboDetector::default();
        let ev = [
            (Some("ControlLeft"), true),
            (Some("ControlLeft"), false),
            (Some("KeyQ"), true),
        ];
        assert!(!feed(&mut d, &ev, ALL));
    }

    #[test]
    fn disabled_combo_does_not_trigger() {
        let mut d = ComboDetector::default();
        let only_alt = ExitCombos {
            ctrl_q: false,
            alt_f4: true,
        };
        assert!(!feed(
            &mut d,
            &[(Some("ControlRight"), true), (Some("KeyQ"), true)],
            only_alt
        ));
    }

    // Regression: AltGr+Q (the German `@`) arrives as phantom Ctrl (unknown key) + Right Alt + Q
    // and must not close the tester.
    #[test]
    fn altgr_q_does_not_trigger_ctrl_q() {
        let mut d = ComboDetector::default();
        let ev = [(None, true), (Some("AltRight"), true), (Some("KeyQ"), true)];
        assert!(!feed(&mut d, &ev, ALL));
    }

    #[test]
    fn plain_q_and_f4_do_not_trigger() {
        let mut d = ComboDetector::default();
        assert!(!feed(
            &mut d,
            &[(Some("KeyQ"), true), (Some("F4"), true)],
            ALL
        ));
    }
}
