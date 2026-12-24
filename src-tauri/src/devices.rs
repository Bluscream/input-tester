//! The list of plugged-in devices, which one is selected for testing, and their live state.

use std::collections::BTreeMap;

use input_tester_capture::devices::DeviceEvent;
use input_tester_core::device::{ControlEvent, DeviceId, DeviceInfo, DeviceKind, DeviceState};
use serde::Serialize;

/// Key presses come from the keyboard hook, which cannot tell keyboards apart while blocking;
/// this entry stands for "whichever keyboard is being typed on" and is always present.
pub const ALL_KEYBOARDS: &str = "kbd:all";

pub struct Devices {
    /// The permanent "all keyboards" entry, kept apart so a selection can always resolve.
    all: DeviceState,
    map: BTreeMap<DeviceId, DeviceState>,
    selected: DeviceId,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    #[serde(flatten)]
    state: DeviceState,
    done: usize,
    total: usize,
}

impl Devices {
    pub fn new() -> Self {
        let all = DeviceState::new(
            DeviceInfo {
                id: DeviceId(ALL_KEYBOARDS.to_owned()),
                kind: DeviceKind::Keyboard,
                name: "Keyboard (all)".to_owned(),
                backend: "hook",
                vendor_id: None,
                product_id: None,
            },
            &[],
            &[],
        );
        Self {
            all,
            map: BTreeMap::new(),
            selected: DeviceId(ALL_KEYBOARDS.to_owned()),
        }
    }

    /// Applies a monitor event. Returns `true` if anything visible changed.
    pub fn apply(&mut self, event: DeviceEvent) -> bool {
        match event {
            DeviceEvent::Added {
                info,
                buttons,
                axes,
            } => {
                tracing::info!(id = %info.id.0, kind = ?info.kind, name = %info.name, "device added");
                // Re-announcements (another interface of the same device, or Raw Input listing
                // present devices again) update the entry and keep its progress.
                match self.map.get_mut(&info.id) {
                    Some(dev) if dev.info == info => false,
                    Some(dev) => {
                        dev.update(info, &buttons, &axes);
                        true
                    }
                    None => {
                        let id = info.id.clone();
                        self.map.insert(id, DeviceState::new(info, &buttons, &axes));
                        true
                    }
                }
            }
            DeviceEvent::Removed(id) => {
                tracing::info!(id = %id.0, "device removed");
                if self.selected == id {
                    self.selected = DeviceId(ALL_KEYBOARDS.to_owned());
                }
                self.map.remove(&id).is_some()
            }
            DeviceEvent::Input(id, input) => match self.map.get_mut(&id) {
                // Mouse motion is far too frequent to log; everything else is useful.
                Some(dev) if !matches!(input, ControlEvent::Motion { .. }) => {
                    tracing::debug!(id = %id.0, ?input, "device input");
                    dev.apply(input);
                    true
                }
                Some(dev) => {
                    dev.apply(input);
                    true
                }
                None => false,
            },
        }
    }

    pub fn select(&mut self, id: &str) -> bool {
        let id = DeviceId(id.to_owned());
        let known = id == self.all.info.id || self.map.contains_key(&id);
        if known {
            self.selected = id;
        }
        known
    }

    pub fn selected(&self) -> &DeviceState {
        self.map.get(&self.selected).unwrap_or(&self.all)
    }

    /// Clears progress of the selected device (keyboards use the key session instead).
    pub fn reset_selected(&mut self) {
        if let Some(dev) = self.map.get_mut(&self.selected) {
            dev.reset();
        }
    }

    /// The selected device's progress, if it is not a keyboard.
    pub fn selected_progress(&self) -> Option<(usize, usize)> {
        let dev = self.selected();
        (dev.info.kind != DeviceKind::Keyboard).then(|| dev.progress())
    }

    pub fn views(&self) -> Vec<DeviceView> {
        std::iter::once(&self.all)
            .chain(self.map.values())
            .map(|state| {
                let (done, total) = state.progress();
                DeviceView {
                    state: state.clone(),
                    done,
                    total,
                }
            })
            .collect()
    }
}
