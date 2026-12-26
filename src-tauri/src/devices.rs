//! The list of plugged-in devices, which one is selected for testing, and their live state.

use std::collections::{BTreeMap, BTreeSet};

use input_tester_capture::devices::DeviceEvent;
use input_tester_core::device::{ControlEvent, DeviceId, DeviceInfo, DeviceKind, DeviceState};
use serde::Serialize;

/// Stand-in keyboard, listed only when no real keyboard can be (e.g. without Raw Input).
/// Key presses come from the keyboard hook, which cannot tell keyboards apart anyway.
const FALLBACK_KEYBOARD: &str = "kbd:any";

pub struct Devices {
    fallback: DeviceState,
    map: BTreeMap<DeviceId, DeviceState>,
    /// What the user picked; `None` (or a device that went away) means "pick a default".
    picked: Option<DeviceId>,
    /// `OpenRGB` device names by USB vendor/product id: nicer than USB product strings.
    names: Vec<(u16, u16, String)>,
    /// Devices the user hid from the list (stable ids like `usb:04d9:1702`).
    hidden: BTreeSet<DeviceId>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    #[serde(flatten)]
    state: DeviceState,
    done: usize,
    total: usize,
    hidden: bool,
}

/// Whether hidden-list `entry` hides device `id`. An entry without a place (`usb:046d:c084`,
/// as Windows and older versions store) hides every device with those USB ids; one with a
/// place (`usb:046d:c084@usb-0000:00:14.0-3`, Linux) hides just that device.
///
/// Version 0.1.4 stored Linux devices without USB ids as `evdev:<place>`; such an entry still
/// hides the device now listed as `<bus>@<place>`.
pub fn hidden_matches(entry: &str, id: &str) -> bool {
    let Some((base, place)) = id.split_once('@') else {
        return entry == id;
    };
    if let Some(old_place) = entry.strip_prefix("evdev:") {
        return !base.contains(':') && old_place == place;
    }
    entry == id || (!entry.contains('@') && base == entry)
}

impl Devices {
    fn is_hidden(&self, id: &DeviceId) -> bool {
        self.hidden.iter().any(|h| hidden_matches(&h.0, &id.0))
    }

    pub fn new(hidden: &[String]) -> Self {
        let fallback = DeviceState::new(
            DeviceInfo {
                id: DeviceId(FALLBACK_KEYBOARD.to_owned()),
                kind: DeviceKind::Keyboard,
                name: "Keyboard".to_owned(),
                backend: "hook",
                vendor_id: None,
                product_id: None,
            },
            &[],
            &[],
        );
        Self {
            fallback,
            map: BTreeMap::new(),
            picked: None,
            names: Vec::new(),
            hidden: hidden.iter().map(|h| DeviceId(h.clone())).collect(),
        }
    }

    /// Renames a device after its `OpenRGB` counterpart, if one shares its USB ids.
    fn named(&self, mut info: DeviceInfo) -> DeviceInfo {
        if let (Some(vid), Some(pid)) = (info.vendor_id, info.product_id)
            && let Some((_, _, name)) = self.names.iter().find(|(v, p, _)| (*v, *p) == (vid, pid))
        {
            info.name.clone_from(name);
        }
        info
    }

    /// Takes `OpenRGB`'s device names and applies them to the devices listed so far.
    pub fn set_names(&mut self, names: Vec<(u16, u16, String)>) {
        self.names = names;
        let ids: Vec<DeviceId> = self.map.keys().cloned().collect();
        for id in ids {
            if let Some(info) = self.map.get(&id).map(|d| d.info.clone()) {
                let renamed = self.named(info);
                if let Some(dev) = self.map.get_mut(&id) {
                    dev.info = renamed;
                }
            }
        }
    }

    pub fn set_hidden(&mut self, hidden: &[String]) {
        self.hidden = hidden.iter().map(|h| DeviceId(h.clone())).collect();
    }

    /// Applies a monitor event. Returns `true` if anything visible changed.
    pub fn apply(&mut self, event: DeviceEvent) -> bool {
        match event {
            DeviceEvent::Added {
                info,
                buttons,
                axes,
            } => {
                let info = self.named(info);
                // Re-announcements (another interface of the same device, or Raw Input listing
                // present devices again) update the entry and keep its progress.
                match self.map.get_mut(&info.id) {
                    Some(dev) if dev.info == info => false,
                    Some(dev) => {
                        tracing::info!(id = %info.id.0, kind = ?info.kind, name = %info.name, "device updated");
                        dev.update(info, &buttons, &axes);
                        true
                    }
                    None => {
                        tracing::info!(id = %info.id.0, kind = ?info.kind, name = %info.name, "device added");
                        let id = info.id.clone();
                        self.map.insert(id, DeviceState::new(info, &buttons, &axes));
                        true
                    }
                }
            }
            DeviceEvent::Removed(id) => {
                tracing::info!(id = %id.0, "device removed");
                self.map.remove(&id).is_some()
            }
            DeviceEvent::Unattributed(input) => {
                let id = self.selected().info.id.clone();
                match self.map.get_mut(&id) {
                    Some(dev) if dev.info.kind == DeviceKind::Mouse => {
                        dev.apply(input);
                        true
                    }
                    _ => false,
                }
            }
            DeviceEvent::Input(id, input) => match self.map.get_mut(&id) {
                // Mouse motion is far too frequent to log; everything else is useful.
                Some(dev) => {
                    if !matches!(input, ControlEvent::Motion { .. }) {
                        tracing::debug!(id = %id.0, ?input, "device input");
                    }
                    dev.apply(input);
                    true
                }
                None => false,
            },
        }
    }

    /// Devices shown in the list: real ones not hidden, else the fallback keyboard when no
    /// real keyboard is listed.
    ///
    /// The fallback stands for "keys from any keyboard". It is listed only when no keyboard is
    /// known at all (none can be listed on this system), or when every device is hidden; a
    /// hidden keyboard next to visible devices leaves no keyboard entry rather than a fallback
    /// that could never receive a key.
    fn visible(&self) -> impl Iterator<Item = &DeviceState> {
        let real: Vec<&DeviceState> = self
            .map
            .values()
            .filter(|d| !self.is_hidden(&d.info.id))
            .collect();
        let knows_keyboard = self
            .map
            .values()
            .any(|d| d.info.kind == DeviceKind::Keyboard);
        let fallback = (!knows_keyboard || real.is_empty()).then_some(&self.fallback);
        fallback.into_iter().chain(real)
    }

    pub fn select(&mut self, id: &str) -> bool {
        let id = DeviceId(id.to_owned());
        let known = self.visible().any(|d| d.info.id == id);
        if known {
            self.picked = Some(id);
        }
        known
    }

    /// Selects the first visible device that `entry` names the way a hidden-list entry does
    /// (`--device`): `usb:320f:505b` without the place Linux ids end in works too.
    pub fn select_entry(&mut self, entry: &str) -> bool {
        let found = self
            .visible()
            .map(|d| d.info.id.clone())
            .find(|id| hidden_matches(entry, &id.0));
        let known = found.is_some();
        if known {
            self.picked = found;
        }
        known
    }

    /// The device being shown and tested: the user's pick while it is visible, else the
    /// `OpenRGB`-lit keyboard, else any keyboard, else the first device.
    pub fn selected(&self) -> &DeviceState {
        let visible: Vec<&DeviceState> = self.visible().collect();
        let named = |d: &&DeviceState| {
            self.names
                .iter()
                .any(|(v, p, _)| (Some(*v), Some(*p)) == (d.info.vendor_id, d.info.product_id))
        };
        let keyboard = |d: &&DeviceState| d.info.kind == DeviceKind::Keyboard;
        self.picked
            .as_ref()
            .and_then(|id| visible.iter().find(|d| &d.info.id == id))
            .or_else(|| visible.iter().find(|d| keyboard(d) && named(d)))
            .or_else(|| visible.iter().find(|d| keyboard(d)))
            .or_else(|| visible.first())
            .copied()
            .unwrap_or(&self.fallback)
    }

    /// Whether a key from the listed device `source` counts for the device under test.
    ///
    /// Keys of hidden devices never count, nor those of listed devices other than the selected
    /// one, so pressing keys on a second keyboard does not fill in the one being tested. A
    /// source that is not listed counts, as do keys while only the fallback keyboard is shown.
    pub fn key_counts_for_selected(&self, source: &DeviceId) -> bool {
        let selected = &self.selected().info.id;
        // The fallback takes every key: it only shows when nothing else can take them.
        if selected.0 == FALLBACK_KEYBOARD {
            return true;
        }
        !self.is_hidden(source) && (selected == source || !self.map.contains_key(source))
    }

    /// Clears progress of the selected device (keyboards use the key session instead).
    pub fn reset_selected(&mut self) {
        let id = self.selected().info.id.clone();
        if let Some(dev) = self.map.get_mut(&id) {
            dev.reset();
        }
    }

    /// Clears the progress of every device.
    pub fn reset_all(&mut self) {
        for dev in self.map.values_mut() {
            dev.reset();
        }
    }

    /// The selected device's progress, if it is not a keyboard.
    pub fn selected_progress(&self) -> Option<(usize, usize)> {
        let dev = self.selected();
        (dev.info.kind != DeviceKind::Keyboard).then(|| dev.progress())
    }

    /// The visible devices, plus hidden ones when `include_hidden` (flagged as such).
    pub fn views(&self, include_hidden: bool) -> Vec<DeviceView> {
        let view = |state: &DeviceState, hidden: bool| {
            let (done, total) = state.progress();
            DeviceView {
                state: state.clone(),
                done,
                total,
                hidden,
            }
        };
        let mut out: Vec<DeviceView> = self.visible().map(|s| view(s, false)).collect();
        if include_hidden {
            out.extend(
                self.map
                    .values()
                    .filter(|d| self.is_hidden(&d.info.id))
                    .map(|s| view(s, true)),
            );
        }
        out
    }

    /// The visible devices as a test-run queue: id, name, kind.
    pub fn run_queue(&self) -> Vec<(DeviceId, String, DeviceKind)> {
        self.visible()
            .map(|d| (d.info.id.clone(), d.info.name.clone(), d.info.kind))
            .collect()
    }

    /// Number of devices currently hidden (and plugged in).
    pub fn hidden_count(&self) -> usize {
        self.map.keys().filter(|id| self.is_hidden(id)).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kbd(id: &str, vid: u16, pid: u16, name: &str) -> DeviceEvent {
        DeviceEvent::Added {
            info: DeviceInfo {
                id: DeviceId(id.to_owned()),
                kind: DeviceKind::Keyboard,
                name: name.to_owned(),
                backend: "raw-input",
                vendor_id: Some(vid),
                product_id: Some(pid),
            },
            buttons: Vec::new(),
            axes: Vec::new(),
        }
    }

    #[test]
    fn fallback_keyboard_only_without_real_keyboards() {
        let mut d = Devices::new(&[]);
        assert_eq!(d.views(false).len(), 1);
        assert_eq!(d.selected().info.id.0, FALLBACK_KEYBOARD);
        d.apply(kbd("usb:320f:505b", 0x320F, 0x505B, "RGB Keyboard"));
        let ids: Vec<String> = d
            .views(false)
            .iter()
            .map(|v| v.state.info.id.0.clone())
            .collect();
        assert_eq!(ids, ["usb:320f:505b"]);
    }

    #[test]
    fn openrgb_names_and_preferred_selection() {
        let mut d = Devices::new(&[]);
        d.apply(kbd("usb:04d9:1702", 0x04D9, 0x1702, "USB Keyboard"));
        d.apply(kbd("usb:320f:505b", 0x320F, 0x505B, "RGB Keyboard"));
        d.set_names(vec![(0x320F, 0x505B, "KOORUI MK104".to_owned())]);
        assert_eq!(
            d.selected().info.name,
            "KOORUI MK104",
            "the lit keyboard is the default"
        );
        assert!(d.select("usb:04d9:1702"));
        assert_eq!(d.selected().info.name, "USB Keyboard");
    }

    fn mouse(id: &str) -> DeviceEvent {
        DeviceEvent::Added {
            info: DeviceInfo {
                id: DeviceId(id.to_owned()),
                kind: DeviceKind::Mouse,
                name: "Mouse".to_owned(),
                backend: "evdev",
                vendor_id: None,
                product_id: None,
            },
            buttons: vec!["Left"],
            axes: Vec::new(),
        }
    }

    fn left_click() -> ControlEvent {
        ControlEvent::Button {
            name: "Left".to_owned(),
            pressed: true,
            value: 1.0,
        }
    }

    #[test]
    fn keys_count_only_for_the_selected_keyboard() {
        let mut d = Devices::new(&[]);
        let any = DeviceId("usb:9999:0001".to_owned());
        assert!(
            d.key_counts_for_selected(&any),
            "fallback keyboard takes every key"
        );
        d.apply(kbd("usb:04d9:1702", 0x04D9, 0x1702, "USB Keyboard"));
        d.apply(kbd("usb:320f:505b", 0x320F, 0x505B, "RGB Keyboard"));
        assert!(d.select("usb:320f:505b"));
        assert!(d.key_counts_for_selected(&DeviceId("usb:320f:505b".to_owned())));
        assert!(!d.key_counts_for_selected(&DeviceId("usb:04d9:1702".to_owned())));
        assert!(
            d.key_counts_for_selected(&any),
            "unlisted sources still count"
        );
    }

    #[test]
    fn unattributed_input_goes_to_a_selected_mouse_only() {
        let mut d = Devices::new(&[]);
        d.apply(kbd("usb:320f:505b", 0x320F, 0x505B, "RGB Keyboard"));
        d.apply(mouse("usb:046d:c084"));
        assert!(
            !d.apply(DeviceEvent::Unattributed(left_click())),
            "a keyboard is selected"
        );
        assert!(d.select("usb:046d:c084"));
        assert!(d.apply(DeviceEvent::Unattributed(left_click())));
        assert_eq!(d.selected().progress().0, 1);
    }

    #[test]
    fn hidden_entries_match_exactly_or_by_usb_ids() {
        let linux = "usb:04d9:1702@usb-0000:00:14.0-7.1";
        assert!(hidden_matches(linux, linux));
        assert!(
            hidden_matches("usb:04d9:1702", linux),
            "Windows-style entries hide all"
        );
        assert!(hidden_matches("usb:04d9:1702", "usb:04d9:1702"));
        assert!(
            !hidden_matches("usb:04d9:1702@usb-1", linux),
            "another port"
        );
        assert!(!hidden_matches("usb:04d9:17", linux), "no prefix matching");
    }

    #[test]
    fn a_device_is_selected_by_its_usb_ids_alone() {
        // `--device usb:320f:505b` on Linux, where listed ids end in the port.
        let mut d = Devices::new(&["usb:1111:2222".to_owned()]);
        for id in [
            "usb:04d9:1702@usb-7",
            "usb:320f:505b@usb-2",
            "usb:1111:2222@usb-3",
        ] {
            d.apply(mouse_dev(id));
        }
        assert!(d.select_entry("usb:320f:505b"));
        assert_eq!(d.selected().info.id.0, "usb:320f:505b@usb-2");
        assert!(d.select_entry("usb:04d9:1702@usb-7"), "the full id");
        assert_eq!(d.selected().info.id.0, "usb:04d9:1702@usb-7");
        for unknown in ["usb:320f:505b@usb-9", "usb:320f", "usb:1111:2222"] {
            assert!(!d.select_entry(unknown), "{unknown}");
        }
        assert_eq!(d.selected().info.id.0, "usb:04d9:1702@usb-7", "kept");
    }

    fn mouse_dev(id: &str) -> DeviceEvent {
        DeviceEvent::Added {
            info: DeviceInfo {
                id: DeviceId(id.to_owned()),
                kind: DeviceKind::Mouse,
                name: "Mouse".to_owned(),
                backend: "evdev",
                vendor_id: None,
                product_id: None,
            },
            buttons: vec!["Left"],
            axes: Vec::new(),
        }
    }

    fn ids(d: &Devices) -> Vec<String> {
        d.views(false)
            .iter()
            .map(|v| v.state.info.id.0.clone())
            .collect()
    }

    #[test]
    fn a_hidden_keyboard_leaves_no_dead_fallback() {
        let hidden = "usb:04d9:1702";
        let mut d = Devices::new(&[hidden.to_owned()]);
        d.apply(kbd(hidden, 0x04D9, 0x1702, "USB Keyboard"));
        d.apply(mouse_dev("usb:046d:c084"));
        assert_eq!(ids(&d), ["usb:046d:c084"], "no keyboard entry at all");
        assert!(!d.key_counts_for_selected(&DeviceId(hidden.to_owned())));
    }

    #[test]
    fn with_everything_hidden_the_fallback_takes_every_key() {
        let hidden = "usb:04d9:1702";
        let mut d = Devices::new(&[hidden.to_owned()]);
        d.apply(kbd(hidden, 0x04D9, 0x1702, "USB Keyboard"));
        assert_eq!(ids(&d), [FALLBACK_KEYBOARD]);
        assert!(d.key_counts_for_selected(&DeviceId(hidden.to_owned())));
    }

    #[test]
    fn old_evdev_entries_still_hide() {
        assert!(hidden_matches(
            "evdev:isa0060/serio0",
            "i8042@isa0060/serio0"
        ));
        assert!(!hidden_matches(
            "evdev:isa0060/serio0",
            "usb:0001:0001@isa0060/serio0"
        ));
        assert!(!hidden_matches("evdev:other", "i8042@isa0060/serio0"));
    }

    #[test]
    fn hidden_devices_leave_the_list_and_the_selection() {
        let mut d = Devices::new(&["usb:04d9:1702".to_owned()]);
        d.apply(kbd("usb:04d9:1702", 0x04D9, 0x1702, "USB Keyboard"));
        d.apply(kbd("usb:320f:505b", 0x320F, 0x505B, "RGB Keyboard"));
        assert_eq!(d.views(false).len(), 1);
        assert_eq!(d.views(true).len(), 2);
        assert!(
            !d.select("usb:04d9:1702"),
            "hidden devices cannot be selected"
        );
        assert_eq!(d.selected().info.id.0, "usb:320f:505b");
        assert_eq!(d.hidden_count(), 1);
    }
}
