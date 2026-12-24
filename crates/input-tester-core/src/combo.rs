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

    /// Feeds one key event; returns `true` when it completes an enabled exit combo.
    ///
    /// `code` is `None` for keys the table does not know, including `AltGr`'s phantom Ctrl,
    /// which must not count as Ctrl (`AltGr`+Q types `@` on German layouts).
    pub fn on_key(&mut self, code: Option<KeyCode>, down: bool, combos: ExitCombos) -> bool {
        let Some(KeyCode(code)) = code else {
            return false;
        };
        match code {
            "ControlLeft" => self.ctrl[0] = down,
            "ControlRight" => self.ctrl[1] = down,
            "AltLeft" => self.alt[0] = down,
            "AltRight" => self.alt[1] = down,
            "KeyQ" if down => return combos.ctrl_q && self.ctrl.contains(&true),
            "F4" if down => return combos.alt_f4 && self.alt.contains(&true),
            _ => {}
        }
        false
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

    fn feed(d: &mut ComboDetector, events: &[(Option<&'static str>, bool)], c: ExitCombos) -> bool {
        events
            .iter()
            .any(|&(code, down)| d.on_key(code.map(KeyCode), down, c))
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
