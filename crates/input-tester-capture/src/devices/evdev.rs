//! Linux keyboards and mice for the device list, fed by the evdev input backend.
//!
//! The backend (`crate::linux`) already opens every keyboard and mouse node under `/dev/input`
//! (with hotplug through inotify), so it reports each node here instead of a second reader
//! opening them again. Nodes are grouped into physical devices by USB vendor and product id,
//! the same way Raw Input groups interfaces on Windows, so ids (`usb:320f:505b`) and hidden
//! lists carry over between platforms.
//!
//! Virtual nodes (an empty `phys`, or bus `BUS_VIRTUAL`: uinput devices made by remappers like
//! xremap or keyd, ydotool, or streaming hosts like Sunshine's libvirtualhid) are not listed:
//! they are not hardware that can be tested, just as Windows ignores injected input. A remapper
//! grabs the real keyboard and re-emits its keys through such a node, so their input is still
//! used, credited to the selected device (see [`DeviceEvent::Unattributed`]).

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError, mpsc::Sender},
};

use input_tester_core::device::{
    ControlEvent, DeviceId, DeviceInfo, DeviceKind, MOUSE_BUTTONS, display_name, physical_kind,
};

use super::DeviceEvent;

/// `BUS_VIRTUAL` from `linux/input.h`.
const BUS_VIRTUAL: u16 = 0x06;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;
/// `BTN_LEFT`, `BTN_RIGHT`, `BTN_MIDDLE`, `BTN_SIDE`, `BTN_EXTRA`, in [`MOUSE_BUTTONS`] order.
const BUTTONS: [u16; 5] = [0x110, 0x111, 0x112, 0x113, 0x114];
/// `BTN_FORWARD` / `BTN_BACK`: some mice report their side buttons with these instead.
const BTN_FORWARD: u16 = 0x115;
const BTN_BACK: u16 = 0x116;

/// What the backend knows about one event node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Node {
    pub name: String,
    /// The kernel's physical path (`usb-0000:00:14.0-2/input0`); empty for uinput devices.
    pub phys: String,
    pub bus: u16,
    pub vendor: u16,
    pub product: u16,
    pub keyboard: bool,
    pub mouse: bool,
}

impl Node {
    /// Made by software rather than plugged in.
    pub(crate) fn is_virtual(&self) -> bool {
        self.phys.trim().is_empty() || self.bus == BUS_VIRTUAL
    }

    /// The physical device this node belongs to: its USB ids where it has them, else its
    /// physical path without the interface suffix.
    fn group_key(&self) -> String {
        if self.vendor != 0 || self.product != 0 {
            format!("usb:{:04x}:{:04x}", self.vendor, self.product)
        } else {
            let port = self.phys.rsplit_once('/').map_or(&*self.phys, |(p, _)| p);
            format!("evdev:{port}")
        }
    }
}

/// One physical device and the nodes it has.
#[derive(Debug)]
struct Group {
    id: DeviceId,
    nodes: HashSet<PathBuf>,
    has_mouse: bool,
    /// The shortest node name: interfaces add suffixes ("… Keyboard", "… Mouse").
    name: Option<String>,
    vendor: u16,
    product: u16,
}

impl Group {
    fn added(&self) -> DeviceEvent {
        let kind = physical_kind(self.name.as_deref(), self.has_mouse);
        let ids = (self.vendor != 0 || self.product != 0).then_some((self.vendor, self.product));
        let (vendor_id, product_id) = ids.unzip();
        DeviceEvent::Added {
            info: DeviceInfo {
                id: self.id.clone(),
                kind,
                name: display_name(self.name.as_deref(), kind, vendor_id, product_id),
                backend: "evdev",
                vendor_id,
                product_id,
            },
            buttons: if kind == DeviceKind::Mouse {
                MOUSE_BUTTONS.to_vec()
            } else {
                Vec::new()
            },
            axes: Vec::new(),
        }
    }
}

/// Physical devices by group key, and which group each node is in.
#[derive(Debug, Default)]
pub(crate) struct Registry {
    groups: HashMap<String, Group>,
    group_of: HashMap<PathBuf, String>,
}

impl Registry {
    /// Records a node. Returns the device id its input counts for (`None` for virtual nodes)
    /// and the device's new or updated `Added` event.
    pub(crate) fn add(
        &mut self,
        path: &Path,
        node: &Node,
    ) -> (Option<DeviceId>, Option<DeviceEvent>) {
        if node.is_virtual() || !(node.keyboard || node.mouse) {
            return (None, None);
        }
        let key = node.group_key();
        self.group_of.insert(path.to_owned(), key.clone());
        let group = self.groups.entry(key.clone()).or_insert_with(|| Group {
            id: DeviceId(key),
            nodes: HashSet::new(),
            has_mouse: false,
            name: None,
            vendor: node.vendor,
            product: node.product,
        });
        group.nodes.insert(path.to_owned());
        group.has_mouse |= node.mouse;
        let name = node.name.trim();
        if !name.is_empty() && group.name.as_ref().is_none_or(|n| name.len() < n.len()) {
            group.name = Some(name.to_owned());
        }
        (Some(group.id.clone()), Some(group.added()))
    }

    /// Forgets a node; reports its device as removed once its last node is gone.
    pub(crate) fn remove(&mut self, path: &Path) -> Option<DeviceEvent> {
        let key = self.group_of.remove(path)?;
        let group = self.groups.get_mut(&key)?;
        group.nodes.remove(path);
        if !group.nodes.is_empty() {
            return None;
        }
        let id = group.id.clone();
        self.groups.remove(&key);
        Some(DeviceEvent::Removed(id))
    }

    /// `Added` events for every device present, for a monitor that starts late.
    fn snapshot(&self) -> Vec<DeviceEvent> {
        self.groups.values().map(Group::added).collect()
    }
}

/// The mouse control an evdev event changes, if any.
pub(crate) fn mouse_event(kind: u16, code: u16, value: i32) -> Option<ControlEvent> {
    match (kind, code) {
        (EV_KEY, _) => {
            let index = match code {
                BTN_BACK => Some(3),
                BTN_FORWARD => Some(4),
                _ => BUTTONS.iter().position(|&b| b == code),
            }?;
            // value: 0 = release, 1 = press, 2 = auto-repeat (not sent for buttons in practice).
            let pressed = value != 0;
            Some(ControlEvent::Button {
                name: MOUSE_BUTTONS.get(index)?.to_string(),
                pressed,
                value: if pressed { 1.0 } else { 0.0 },
            })
        }
        (EV_REL, REL_X) if value != 0 => Some(ControlEvent::Motion { dx: value, dy: 0 }),
        (EV_REL, REL_Y) if value != 0 => Some(ControlEvent::Motion { dx: 0, dy: value }),
        (EV_REL, REL_WHEEL) if value != 0 => Some(ControlEvent::Scroll {
            vertical: value,
            horizontal: 0,
        }),
        (EV_REL, REL_HWHEEL) if value != 0 => Some(ControlEvent::Scroll {
            vertical: 0,
            horizontal: value,
        }),
        _ => None,
    }
}

/// The registry plus the monitor currently listening, if any.
struct State {
    registry: Registry,
    sink: Option<(u64, Sender<DeviceEvent>)>,
    next_monitor: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut guard = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    f(guard.get_or_insert_with(|| State {
        registry: Registry::default(),
        sink: None,
        next_monitor: 0,
    }))
}

impl State {
    fn send(&self, event: DeviceEvent) {
        if let Some((_, sink)) = &self.sink {
            // A closed receiver means the monitor's owner is going away.
            let _ = sink.send(event);
        }
    }
}

/// The backend opened a node. Returns the device id its input counts for.
pub(crate) fn node_added(path: &Path, node: &Node) -> Option<DeviceId> {
    with_state(|s| {
        let (id, event) = s.registry.add(path, node);
        if let Some(event) = event {
            s.send(event);
        }
        id
    })
}

/// The backend closed a node (unplugged, or the hook stopped).
pub(crate) fn node_removed(path: &Path) {
    with_state(|s| {
        if let Some(event) = s.registry.remove(path) {
            s.send(event);
        }
    });
}

/// A mouse event from a node: credited to its device, or to the selected one for virtual nodes.
pub(crate) fn node_input(device: Option<&DeviceId>, event: ControlEvent) {
    with_state(|s| {
        s.send(match device {
            Some(id) => DeviceEvent::Input(id.clone(), event),
            None => DeviceEvent::Unattributed(event),
        });
    });
}

/// Delivers the evdev devices to one sink while alive (the newest monitor wins).
pub(super) struct Monitor {
    id: u64,
}

impl Monitor {
    pub(super) fn start(sink: Sender<DeviceEvent>) -> Self {
        with_state(|s| {
            s.next_monitor += 1;
            let id = s.next_monitor;
            for event in s.registry.snapshot() {
                // A closed receiver is noticed again on the next send; nothing to do here.
                let _ = sink.send(event);
            }
            s.sink = Some((id, sink));
            Self { id }
        })
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        with_state(|s| {
            if s.sink.as_ref().is_some_and(|(id, _)| *id == self.id) {
                s.sink = None;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, phys: &str, ids: (u16, u16), keyboard: bool, mouse: bool) -> Node {
        Node {
            name: name.to_owned(),
            phys: phys.to_owned(),
            bus: 0x03,
            vendor: ids.0,
            product: ids.1,
            keyboard,
            mouse,
        }
    }

    fn added_info(event: Option<DeviceEvent>) -> DeviceInfo {
        match event {
            Some(DeviceEvent::Added { info, .. }) => info,
            other => panic!("expected Added, got {other:?}"),
        }
    }

    #[test]
    fn virtual_nodes_are_recognised() {
        let xremap = node("xremap", "", (0x1234, 0x5678), true, true);
        assert!(xremap.is_virtual(), "uinput devices have no phys");
        let mut ydotool = node("ydotoold virtual device", "x", (0x2333, 0x6666), true, true);
        ydotool.bus = BUS_VIRTUAL;
        assert!(ydotool.is_virtual());
        let real = node(
            "USB Keyboard",
            "usb-0000:00:14.0-7.1/input0",
            (1, 2),
            true,
            false,
        );
        assert!(!real.is_virtual());

        let mut r = Registry::default();
        assert_eq!(
            r.add(Path::new("/dev/input/event29"), &xremap),
            (None, None)
        );
        assert_eq!(r.snapshot(), Vec::new(), "virtual devices are not listed");
    }

    #[test]
    fn interfaces_group_into_one_physical_device() {
        let mut r = Registry::default();
        let ids = (0x046D, 0xC084);
        let phys = "usb-0000:00:14.0-1.4.5/input";
        let mouse = node("Logitech G203 Prodigy Gaming Mouse", phys, ids, false, true);
        let keys = node(
            "Logitech G203 Prodigy Gaming Mouse Keyboard",
            phys,
            ids,
            true,
            false,
        );
        // The keyboard interface first: the shorter mouse name must still win.
        let (id, first) = r.add(Path::new("/dev/input/event9"), &keys);
        assert_eq!(id, Some(DeviceId("usb:046d:c084".into())));
        assert_eq!(
            added_info(first).kind,
            DeviceKind::Mouse,
            "the name says mouse even before the mouse interface"
        );
        let info = added_info(r.add(Path::new("/dev/input/event8"), &mouse).1);
        assert_eq!(info.kind, DeviceKind::Mouse);
        assert_eq!(info.name, "Logitech G203 Prodigy Gaming Mouse");
        assert_eq!(
            (info.vendor_id, info.product_id),
            (Some(0x046D), Some(0xC084))
        );
        assert_eq!(info.backend, "evdev");
        assert_eq!(r.snapshot().len(), 1);
    }

    #[test]
    fn keyboard_with_a_mouse_interface_stays_a_keyboard() {
        let mut r = Registry::default();
        let ids = (0x320F, 0x505B);
        let p = "usb-0000:00:14.0-2/input1";
        r.add(
            Path::new("/e3"),
            &node("Evision RGB Keyboard", p, ids, true, false),
        );
        let info = added_info(
            r.add(
                Path::new("/e6"),
                &node("Evision RGB Keyboard Mouse", p, ids, false, true),
            )
            .1,
        );
        assert_eq!(info.kind, DeviceKind::Keyboard);
        assert_eq!(info.name, "Evision RGB Keyboard");
        assert_eq!(info.id.0, "usb:320f:505b");
    }

    #[test]
    fn removal_waits_for_the_last_node() {
        let mut r = Registry::default();
        let ids = (0x1038, 0x184C);
        let p = "usb-0000:00:14.0-11/input0";
        r.add(
            Path::new("/e14"),
            &node("SteelSeries Rival 3", p, ids, false, true),
        );
        r.add(
            Path::new("/e15"),
            &node("SteelSeries Rival 3 Keyboard", p, ids, true, false),
        );
        assert_eq!(
            r.remove(Path::new("/e15")),
            None,
            "the mouse node is still there"
        );
        assert_eq!(
            r.remove(Path::new("/e14")),
            Some(DeviceEvent::Removed(DeviceId("usb:1038:184c".into())))
        );
        assert_eq!(r.remove(Path::new("/e14")), None, "already gone");
        assert_eq!(r.snapshot(), Vec::new());
    }

    #[test]
    fn devices_without_usb_ids_are_keyed_by_port() {
        let n = node("AT keyboard", "isa0060/serio0/input0", (0, 0), true, false);
        assert_eq!(n.group_key(), "evdev:isa0060/serio0");
    }

    #[test]
    fn mouse_events_map_to_controls() {
        let button = |name: &str, pressed: bool| {
            Some(ControlEvent::Button {
                name: name.to_owned(),
                pressed,
                value: if pressed { 1.0 } else { 0.0 },
            })
        };
        assert_eq!(mouse_event(EV_KEY, 0x110, 1), button("Left", true));
        assert_eq!(mouse_event(EV_KEY, 0x111, 0), button("Right", false));
        assert_eq!(mouse_event(EV_KEY, 0x113, 1), button("Back", true));
        assert_eq!(mouse_event(EV_KEY, BTN_BACK, 1), button("Back", true));
        assert_eq!(mouse_event(EV_KEY, BTN_FORWARD, 1), button("Forward", true));
        assert_eq!(
            mouse_event(EV_KEY, 30, 1),
            None,
            "KEY_A is not a mouse button"
        );
        assert_eq!(
            mouse_event(EV_REL, REL_X, -3),
            Some(ControlEvent::Motion { dx: -3, dy: 0 })
        );
        assert_eq!(
            mouse_event(EV_REL, REL_WHEEL, 1),
            Some(ControlEvent::Scroll {
                vertical: 1,
                horizontal: 0
            })
        );
        assert_eq!(mouse_event(EV_REL, REL_Y, 0), None);
        assert_eq!(
            mouse_event(EV_REL, 0x0B, 120),
            None,
            "hi-res wheel is ignored"
        );
    }
}
