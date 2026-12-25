//! Linux keyboards and mice for the device list, fed by the evdev input backend.
//!
//! The backend (`crate::linux`) already opens every keyboard and mouse node under `/dev/input`
//! (with hotplug through inotify), so it reports each node here instead of a second reader
//! opening them again.
//!
//! Nodes are grouped into physical devices by bus and physical path: the kernel's `phys`
//! without its `/inputN` interface suffix (the USB port), or the device address (`uniq`) on
//! Bluetooth, where `phys` names the adapter. Ids read `usb:320f:505b@usb-0000:00:14.0-2`: the
//! USB ids (for `OpenRGB` naming) plus where the device sits, so two identical keyboards are two
//! entries. Windows ids have no `@…` part; a hidden-list entry without one hides every device
//! with those USB ids (see the app's device list), so lists carry over between platforms.
//!
//! A combined receiver is listed as a keyboard and a mouse (`…#mouse`), so both can be tested.
//! The USB descriptors decide: a receiver has a boot-keyboard interface with a whole typing
//! block and a boot-mouse interface with a real pointer. A gaming mouse's macro keys sit on a
//! non-boot interface (subclass 0), so such a mouse stays one entry even though that interface
//! declares a full key set. A keyboard with a pointer function on a boot-mouse interface looks
//! exactly like a receiver in its descriptors, so a product name that says "keyboard" or
//! "mouse" vetoes the split. Every other device is one entry, its kind from [`physical_kind`].
//!
//! Virtual nodes (an empty `phys`, or bus `BUS_VIRTUAL`: uinput devices made by remappers like
//! xremap or keyd, ydotool, or streaming hosts like Sunshine's libvirtualhid) are not listed:
//! they are not hardware that can be tested, just as Windows ignores injected input. A remapper
//! grabs the real keyboard and re-emits its keys through such a node, so their input is still
//! used, credited to the selected device (see [`DeviceEvent::Unattributed`]).

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError, mpsc::Sender},
};

use input_tester_core::device::{
    ControlEvent, DeviceId, DeviceInfo, DeviceKind, MOUSE_BUTTONS, display_name, kind_from_name,
    physical_kind,
};

use super::DeviceEvent;

/// Bus types from `linux/input.h`.
const BUS_USB: u16 = 0x03;
const BUS_BLUETOOTH: u16 = 0x05;
const BUS_VIRTUAL: u16 = 0x06;
const BUS_I8042: u16 = 0x11;
const BUS_RS232: u16 = 0x13;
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
/// Suffix of the mouse half of a combined receiver's id.
const MOUSE_SUFFIX: &str = "#mouse";

/// The USB HID boot protocol of the interface a node sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Boot {
    /// Not USB, or not a boot interface (subclass 0: macro keys, vendor functions).
    None,
    Keyboard,
    Mouse,
}

impl Boot {
    pub(crate) fn from_protocol(protocol: u8) -> Self {
        match protocol {
            1 => Self::Keyboard,
            2 => Self::Mouse,
            _ => Self::None,
        }
    }
}

/// What the backend knows about one event node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Node {
    pub name: String,
    /// The kernel's physical path (`usb-0000:00:14.0-2/input0`); empty for uinput devices.
    pub phys: String,
    /// The kernel's unique id: a serial number, or the device address on Bluetooth.
    pub uniq: String,
    pub bus: u16,
    pub vendor: u16,
    pub product: u16,
    /// Keys: `Full` is letters, digits, space and enter (a keyboard to type on).
    pub keys: Capability,
    /// Pointer: `Full` is relative X/Y and a left button (not a vestigial mouse function).
    pub pointer: Capability,
    pub boot: Boot,
}

/// How much of a keyboard or a pointer a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Capability {
    No,
    /// Enough to count (some keys, or movement or a left button).
    Partial,
    Full,
}

impl Capability {
    pub(crate) fn of(some: bool, full: bool) -> Self {
        match (some, full) {
            (false, _) => Self::No,
            (true, false) => Self::Partial,
            (true, true) => Self::Full,
        }
    }

    fn any(self) -> bool {
        self != Self::No
    }
}

/// What the device grouping keeps per node.
#[derive(Debug, Clone)]
struct NodeTraits {
    keys: Capability,
    pointer: Capability,
    boot: Boot,
    /// The USB interface (the `inputN` end of `phys`), to tell interfaces apart.
    interface: String,
}

impl NodeTraits {
    fn mouse(&self) -> bool {
        self.pointer.any()
    }

    /// A full keyboard on a boot-keyboard interface.
    fn boot_keyboard(&self) -> bool {
        self.keys == Capability::Full && self.boot == Boot::Keyboard
    }

    /// A full pointer on a boot-mouse interface.
    fn boot_mouse(&self) -> bool {
        self.pointer == Capability::Full && self.boot == Boot::Mouse
    }
}

impl Node {
    /// Made by software rather than plugged in.
    pub(crate) fn is_virtual(&self) -> bool {
        self.phys.trim().is_empty() || self.bus == BUS_VIRTUAL
    }

    fn has_ids(&self) -> bool {
        self.vendor != 0 || self.product != 0
    }

    /// The physical device this node belongs to (also its device id).
    fn group_key(&self) -> String {
        let prefix = match self.bus {
            BUS_USB => "usb".to_owned(),
            BUS_BLUETOOTH => "bluetooth".to_owned(),
            BUS_I8042 => "i8042".to_owned(),
            BUS_RS232 => "serio".to_owned(),
            bus => format!("bus{bus:02x}"),
        };
        let uniq = self.uniq.trim();
        let place = if self.bus == BUS_BLUETOOTH && !uniq.is_empty() {
            uniq.to_ascii_lowercase()
        } else {
            let phys = self.phys.trim();
            match phys.rsplit_once('/') {
                Some((port, last)) if last.starts_with("input") => port.to_owned(),
                _ => phys.to_owned(),
            }
        };
        if self.has_ids() {
            format!("{prefix}:{:04x}:{:04x}@{place}", self.vendor, self.product)
        } else {
            format!("{prefix}@{place}")
        }
    }
}

/// Drops a repeated first word (`SteelSeries SteelSeries Rival 3`): some devices repeat the
/// vendor.
fn tidy_name(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    match words.as_slice() {
        [first, second, rest @ ..] if first.eq_ignore_ascii_case(second) => std::iter::once(*first)
            .chain(rest.iter().copied())
            .collect::<Vec<_>>()
            .join(" "),
        _ => words.join(" "),
    }
}

/// One physical device and its nodes (keyboard/mouse capabilities per node).
#[derive(Debug)]
struct Group {
    key: String,
    nodes: HashMap<PathBuf, NodeTraits>,
    /// The shortest node name: interfaces add suffixes ("… Keyboard", "… Mouse").
    name: Option<String>,
    vendor: u16,
    product: u16,
}

/// One device list entry of a group.
struct Entry {
    id: DeviceId,
    kind: DeviceKind,
    name: Option<String>,
}

impl Group {
    fn has(&self, pick: fn(&NodeTraits) -> bool) -> bool {
        self.nodes.values().any(pick)
    }

    /// A full pointer on an interface other than the boot keyboard's, where no node has a full
    /// key block: a dongle's mouse function that is not a boot mouse. (A gaming mouse's macro
    /// interface has the full key block, and no boot keyboard anyway.)
    fn separate_pointer(&self) -> bool {
        let keyboard_ifaces: Vec<&str> = self
            .nodes
            .values()
            .filter(|n| n.boot_keyboard())
            .map(|n| n.interface.as_str())
            .collect();
        self.nodes.values().any(|n| {
            n.pointer == Capability::Full
                && !keyboard_ifaces.contains(&n.interface.as_str())
                && !self
                    .nodes
                    .values()
                    .any(|o| o.interface == n.interface && o.keys == Capability::Full)
        })
    }

    /// A combined receiver: a real keyboard and a real pointer on boot interfaces, and a name
    /// that does not say what it is (see the module docs).
    fn combined(&self) -> bool {
        self.has(NodeTraits::boot_keyboard)
            && (self.has(NodeTraits::boot_mouse) || self.separate_pointer())
            && kind_from_name(self.name.as_deref()).is_none()
    }

    fn mouse_id(&self) -> DeviceId {
        DeviceId(format!("{}{MOUSE_SUFFIX}", self.key))
    }

    fn entries(&self) -> Vec<Entry> {
        if self.combined() {
            let half = |part: &str| self.name.as_ref().map(|n| format!("{n} ({part})"));
            return vec![
                Entry {
                    id: DeviceId(self.key.clone()),
                    kind: DeviceKind::Keyboard,
                    name: half("keyboard"),
                },
                Entry {
                    id: self.mouse_id(),
                    kind: DeviceKind::Mouse,
                    name: half("mouse"),
                },
            ];
        }
        vec![Entry {
            id: DeviceId(self.key.clone()),
            kind: physical_kind(self.name.as_deref(), self.has(NodeTraits::mouse)),
            name: self.name.clone(),
        }]
    }

    fn added(&self) -> Vec<DeviceEvent> {
        let ids = (self.vendor != 0 || self.product != 0).then_some((self.vendor, self.product));
        let (vendor_id, product_id) = ids.unzip();
        self.entries()
            .into_iter()
            .map(|e| DeviceEvent::Added {
                info: DeviceInfo {
                    id: e.id,
                    kind: e.kind,
                    name: display_name(e.name.as_deref(), e.kind, vendor_id, product_id),
                    backend: "evdev",
                    vendor_id,
                    product_id,
                },
                buttons: if e.kind == DeviceKind::Mouse {
                    MOUSE_BUTTONS.to_vec()
                } else {
                    Vec::new()
                },
                axes: Vec::new(),
            })
            .collect()
    }

    /// The entry a node's keys (`mouse == false`) or mouse input count for.
    fn source(&self, mouse: bool) -> DeviceId {
        if mouse && self.combined() {
            self.mouse_id()
        } else {
            DeviceId(self.key.clone())
        }
    }
}

/// Physical devices by group key, and which group each node is in.
#[derive(Debug, Default)]
pub(crate) struct Registry {
    groups: BTreeMap<String, Group>,
    group_of: HashMap<PathBuf, String>,
}

impl Registry {
    fn ids_of(&self, key: &str) -> Vec<DeviceId> {
        self.groups
            .get(key)
            .map_or_default(|g| g.entries().into_iter().map(|e| e.id).collect())
    }

    /// The events that bring a listener from `before` (the group's old entries) to now.
    fn diff(&self, key: &str, before: &[DeviceId]) -> Vec<DeviceEvent> {
        let now = self.groups.get(key).map_or_default(Group::added);
        let mut events: Vec<DeviceEvent> = before
            .iter()
            .filter(|id| {
                !now.iter()
                    .any(|e| matches!(e, DeviceEvent::Added { info, .. } if &info.id == *id))
            })
            .cloned()
            .map(DeviceEvent::Removed)
            .collect();
        events.extend(now);
        events
    }

    /// Records a node without reporting it; returns its group key (`None` if not listed).
    fn insert(&mut self, path: &Path, node: &Node) -> Option<String> {
        if node.is_virtual() || !(node.keys.any() || node.pointer.any()) {
            return None;
        }
        let key = node.group_key();
        self.group_of.insert(path.to_owned(), key.clone());
        let group = self.groups.entry(key.clone()).or_insert_with(|| Group {
            key: key.clone(),
            nodes: HashMap::new(),
            name: None,
            vendor: node.vendor,
            product: node.product,
        });
        let interface = node
            .phys
            .rsplit_once('/')
            .map_or("", |(_, last)| last)
            .to_owned();
        let traits = NodeTraits {
            keys: node.keys,
            pointer: node.pointer,
            boot: node.boot,
            interface,
        };
        group.nodes.insert(path.to_owned(), traits);
        let name = tidy_name(&node.name);
        if !name.is_empty() && group.name.as_ref().is_none_or(|n| name.len() < n.len()) {
            group.name = Some(name);
        }
        Some(key)
    }

    /// Records nodes; returns the events for the devices they changed, each in its final state.
    pub(crate) fn add_all<'a>(
        &mut self,
        nodes: impl IntoIterator<Item = (&'a Path, &'a Node)>,
    ) -> Vec<DeviceEvent> {
        let mut before: BTreeMap<String, Vec<DeviceId>> = BTreeMap::new();
        for (path, node) in nodes {
            if node.is_virtual() {
                continue;
            }
            let key = node.group_key();
            let old = self.ids_of(&key);
            before.entry(key).or_insert(old);
            self.insert(path, node);
        }
        before
            .iter()
            .flat_map(|(key, old)| self.diff(key, old))
            .collect()
    }

    /// Forgets a node; its device is reported removed once its last node is gone (a combined
    /// receiver losing one half becomes a single device again).
    pub(crate) fn remove(&mut self, path: &Path) -> Vec<DeviceEvent> {
        let Some(key) = self.group_of.remove(path) else {
            return Vec::new();
        };
        let before = self.ids_of(&key);
        if let Some(group) = self.groups.get_mut(&key) {
            group.nodes.remove(path);
            if group.nodes.is_empty() {
                self.groups.remove(&key);
            }
        }
        self.diff(&key, &before)
    }

    /// The device a node's keys (`mouse == false`) or mouse input count for.
    pub(crate) fn source(&self, path: &Path, mouse: bool) -> Option<DeviceId> {
        let key = self.group_of.get(path)?;
        Some(self.groups.get(key)?.source(mouse))
    }

    /// `Added` events for every device present, for a monitor that starts late.
    fn snapshot(&self) -> Vec<DeviceEvent> {
        self.groups.values().flat_map(Group::added).collect()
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
    fn send_all(&self, events: Vec<DeviceEvent>) {
        if let Some((_, sink)) = &self.sink {
            for event in events {
                // A closed receiver means the monitor's owner is going away.
                let _ = sink.send(event);
            }
        }
    }
}

/// The backend opened nodes (all present ones at start, or one hotplugged node).
pub(crate) fn nodes_added(nodes: &[(PathBuf, Node)]) {
    with_state(|s| {
        let events = s
            .registry
            .add_all(nodes.iter().map(|(p, n)| (p.as_path(), n)));
        s.send_all(events);
    });
}

/// The backend closed a node (unplugged, or the hook stopped).
pub(crate) fn node_removed(path: &Path) {
    with_state(|s| {
        let events = s.registry.remove(path);
        s.send_all(events);
    });
}

/// The listed device a node's keys count for; `None` for virtual nodes.
pub(crate) fn key_source(path: &Path) -> Option<DeviceId> {
    with_state(|s| s.registry.source(path, false))
}

/// A mouse event from a node: credited to its device, or to the selected one for virtual nodes.
pub(crate) fn node_input(path: &Path, event: ControlEvent) {
    with_state(|s| {
        let event = match s.registry.source(path, true) {
            Some(id) => DeviceEvent::Input(id, event),
            None => DeviceEvent::Unattributed(event),
        };
        s.send_all(vec![event]);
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

    const EVISION: &str = "usb-0000:00:14.0-2";

    fn node(name: &str, phys: &str, ids: (u16, u16), keyboard: bool, mouse: bool) -> Node {
        Node {
            name: name.to_owned(),
            phys: phys.to_owned(),
            uniq: String::new(),
            bus: BUS_USB,
            vendor: ids.0,
            product: ids.1,
            keys: Capability::of(keyboard, keyboard),
            pointer: Capability::of(mouse, mouse),
            boot: Boot::None,
        }
    }

    /// A node on a USB interface with the given boot protocol.
    fn on(boot: Boot, mut n: Node) -> Node {
        n.boot = boot;
        n
    }

    fn infos(events: &[DeviceEvent]) -> Vec<DeviceInfo> {
        events
            .iter()
            .filter_map(|e| match e {
                DeviceEvent::Added { info, .. } => Some(info.clone()),
                _ => None,
            })
            .collect()
    }

    fn removed(events: &[DeviceEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                DeviceEvent::Removed(id) => Some(id.0.clone()),
                _ => None,
            })
            .collect()
    }

    fn add(r: &mut Registry, path: &str, n: &Node) -> Vec<DeviceEvent> {
        r.add_all([(Path::new(path), n)])
    }

    #[test]
    fn virtual_nodes_are_not_listed() {
        let xremap = node("xremap", "", (0x1234, 0x5678), true, true);
        assert!(xremap.is_virtual(), "uinput devices have no phys");
        let mut ydotool = node("ydotoold virtual device", "x", (0x2333, 0x6666), true, true);
        ydotool.bus = BUS_VIRTUAL;
        assert!(ydotool.is_virtual());
        assert!(!node("USB Keyboard", "usb-1/input0", (1, 2), true, false).is_virtual());

        let mut r = Registry::default();
        assert_eq!(add(&mut r, "/e29", &xremap), Vec::new());
        assert_eq!(r.source(Path::new("/e29"), false), None);
        assert_eq!(r.snapshot(), Vec::new(), "virtual devices are not listed");
    }

    #[test]
    fn ids_name_the_bus_ids_and_place() {
        let usb = node(
            "K",
            &format!("{EVISION}/input1"),
            (0x320F, 0x505B),
            true,
            false,
        );
        assert_eq!(usb.group_key(), "usb:320f:505b@usb-0000:00:14.0-2");
        let mut ps2 = node("AT keyboard", "isa0060/serio0/input0", (1, 1), true, false);
        ps2.bus = BUS_I8042;
        assert_eq!(ps2.group_key(), "i8042:0001:0001@isa0060/serio0");
        let mut bt = node(
            "BT Mouse",
            "aa:bb:cc:dd:ee:ff",
            (0x046D, 0xB023),
            false,
            true,
        );
        bt.bus = BUS_BLUETOOTH;
        bt.uniq = "11:22:33:44:55:66".to_owned();
        assert_eq!(
            bt.group_key(),
            "bluetooth:046d:b023@11:22:33:44:55:66",
            "Bluetooth phys names the adapter, uniq the device"
        );
        let mut no_ids = node("Thing", "platform-x/input3", (0, 0), true, false);
        no_ids.bus = 0x19;
        assert_eq!(no_ids.group_key(), "bus19@platform-x");
    }

    #[test]
    fn interfaces_group_into_one_device_in_its_final_state() {
        let mut r = Registry::default();
        let (ids, phys) = ((0x046D, 0xC084), "usb-0000:00:14.0-1.4.5");
        let keys = node(
            "Logitech G203 Prodigy Gaming Mouse Keyboard",
            phys,
            ids,
            true,
            false,
        );
        let mouse = node("Logitech G203 Prodigy Gaming Mouse", phys, ids, false, true);
        let events = r.add_all([(Path::new("/e9"), &keys), (Path::new("/e8"), &mouse)]);
        let infos = infos(&events);
        assert_eq!(
            infos.len(),
            1,
            "one event per device, already complete: {events:?}"
        );
        assert_eq!(infos[0].kind, DeviceKind::Mouse);
        assert_eq!(infos[0].name, "Logitech G203 Prodigy Gaming Mouse");
        assert_eq!(
            (infos[0].vendor_id, infos[0].product_id),
            (Some(0x046D), Some(0xC084))
        );
        let id = DeviceId(format!("usb:046d:c084@{phys}"));
        assert_eq!(
            r.source(Path::new("/e9"), false),
            Some(id.clone()),
            "macro keys"
        );
        assert_eq!(r.source(Path::new("/e8"), true), Some(id));
    }

    #[test]
    fn identical_devices_on_two_ports_stay_apart() {
        let mut r = Registry::default();
        let ids = (0x04D9, 0x1702);
        add(
            &mut r,
            "/a",
            &node("USB Keyboard", "usb-1/input0", ids, true, false),
        );
        add(
            &mut r,
            "/b",
            &node("USB Keyboard", "usb-2/input0", ids, true, false),
        );
        assert_eq!(r.snapshot().len(), 2);
        assert_eq!(removed(&r.remove(Path::new("/a"))), ["usb:04d9:1702@usb-1"]);
        assert_eq!(r.snapshot().len(), 1, "the other one stays");
    }

    #[test]
    fn keyboard_with_a_mouse_interface_stays_one_keyboard() {
        let mut r = Registry::default();
        let ids = (0x320F, 0x505B);
        add(
            &mut r,
            "/e3",
            &node("Evision RGB Keyboard", EVISION, ids, true, false),
        );
        let events = add(
            &mut r,
            "/e6",
            &node("Evision RGB Keyboard Mouse", EVISION, ids, false, true),
        );
        let infos = infos(&events);
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].kind, DeviceKind::Keyboard);
        assert_eq!(infos[0].name, "Evision RGB Keyboard");
    }

    #[test]
    fn a_combined_receiver_is_a_keyboard_and_a_mouse() {
        let mut r = Registry::default();
        let (ids, phys) = ((0x046D, 0xC52B), "usb-3");
        let name = "Logitech USB Receiver";
        let keys = on(
            Boot::Keyboard,
            node(name, &format!("{phys}/input0"), ids, true, false),
        );
        let mouse = on(
            Boot::Mouse,
            node(name, &format!("{phys}/input1"), ids, false, true),
        );
        add(&mut r, "/k", &keys);
        let events = add(&mut r, "/m", &mouse);
        let kinds: Vec<(String, DeviceKind)> = infos(&events)
            .into_iter()
            .map(|i| (i.name, i.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                (
                    "Logitech USB Receiver (keyboard)".to_owned(),
                    DeviceKind::Keyboard
                ),
                (
                    "Logitech USB Receiver (mouse)".to_owned(),
                    DeviceKind::Mouse
                ),
            ]
        );
        let base = format!("usb:046d:c52b@{phys}");
        assert_eq!(
            r.source(Path::new("/k"), false),
            Some(DeviceId(base.clone()))
        );
        assert_eq!(
            r.source(Path::new("/m"), true),
            Some(DeviceId(format!("{base}#mouse")))
        );
        // Losing the mouse half leaves one keyboard and removes the mouse entry.
        let events = r.remove(Path::new("/m"));
        assert_eq!(removed(&events), [format!("{base}#mouse")]);
        assert_eq!(infos(&events)[0].kind, DeviceKind::Keyboard);
    }

    #[test]
    fn a_dongle_with_a_non_boot_pointer_is_split() {
        // Boot keyboard on interface 0; the mouse on a vendor (non-boot) interface 1 that has
        // no key block of its own.
        let mut r = Registry::default();
        let (ids, phys) = ((0x25A7, 0xFA23), "usb-4");
        let name = "2.4G Wireless Receiver";
        let keys = on(
            Boot::Keyboard,
            node(name, &format!("{phys}/input0"), ids, true, false),
        );
        let mouse = on(
            Boot::None,
            node(name, &format!("{phys}/input1"), ids, false, true),
        );
        let events = r.add_all([(Path::new("/k"), &keys), (Path::new("/m"), &mouse)]);
        let kinds: Vec<DeviceKind> = infos(&events).into_iter().map(|i| i.kind).collect();
        assert_eq!(kinds, [DeviceKind::Keyboard, DeviceKind::Mouse]);
    }

    #[test]
    fn a_pointer_beside_a_full_key_block_does_not_split() {
        // Same shape, but interface 1 also carries a full key block (macro-style): one device.
        let mut r = Registry::default();
        let (ids, phys) = ((0x25A7, 0xFA23), "usb-4");
        let name = "2.4G Wireless Receiver";
        let events = r.add_all([
            (
                Path::new("/k"),
                &on(
                    Boot::Keyboard,
                    node(name, &format!("{phys}/input0"), ids, true, false),
                ),
            ),
            (
                Path::new("/m"),
                &on(
                    Boot::None,
                    node(name, &format!("{phys}/input1"), ids, false, true),
                ),
            ),
            (
                Path::new("/x"),
                &on(
                    Boot::None,
                    node(name, &format!("{phys}/input1"), ids, true, false),
                ),
            ),
        ]);
        assert_eq!(infos(&events).len(), 1, "{events:?}");
    }

    #[test]
    fn mice_with_macro_keys_stay_one_mouse() {
        // Rival 3 and G203: boot-mouse interface 0, and a non-boot interface 1 whose keyboard
        // node declares a full key set. Names are left neutral: the descriptors decide.
        for (ids, phys) in [
            ((0x1038, 0x184C), "usb-11"),
            ((0x046D, 0xC084), "usb-1.4.5"),
        ] {
            let mut r = Registry::default();
            let mouse = on(
                Boot::Mouse,
                node("Gamer 3", &format!("{phys}/input0"), ids, false, true),
            );
            let keys = on(
                Boot::None,
                node("Gamer 3 Kbd", &format!("{phys}/input1"), ids, true, false),
            );
            let events = r.add_all([(Path::new("/m"), &mouse), (Path::new("/k"), &keys)]);
            let infos = infos(&events);
            assert_eq!(infos.len(), 1, "{events:?}");
            assert_eq!(infos[0].kind, DeviceKind::Mouse);
        }
    }

    #[test]
    fn a_keyboard_with_a_pointer_interface_stays_one_keyboard() {
        // Evision 320F:505B: boot keyboard on interface 0; a boot-mouse interface 1 with extra
        // keys and a real pointer. Same descriptors as a receiver; the name vetoes the split.
        let mut r = Registry::default();
        let (ids, p) = ((0x320F, 0x505B), "usb-0000:00:14.0-2");
        let name = "Evision RGB Keyboard";
        let events = r.add_all([
            (
                Path::new("/e3"),
                &on(
                    Boot::Keyboard,
                    node(name, &format!("{p}/input0"), ids, true, false),
                ),
            ),
            (
                Path::new("/e4"),
                &on(
                    Boot::Mouse,
                    node(name, &format!("{p}/input1"), ids, true, false),
                ),
            ),
            (
                Path::new("/e6"),
                &on(
                    Boot::Mouse,
                    node(
                        "Evision RGB Keyboard Mouse",
                        &format!("{p}/input1"),
                        ids,
                        false,
                        true,
                    ),
                ),
            ),
        ]);
        let infos = infos(&events);
        assert_eq!(infos.len(), 1, "{events:?}");
        assert_eq!(infos[0].kind, DeviceKind::Keyboard);
    }

    #[test]
    fn a_media_interface_does_not_split_a_keyboard() {
        // A keyboard whose second interface has a few consumer keys and no pointer.
        let mut r = Registry::default();
        let (ids, p) = ((0x04D9, 0x1702), "usb-7.1");
        let mut media = on(
            Boot::None,
            node("Board", &format!("{p}/input1"), ids, true, false),
        );
        media.keys = Capability::Partial;
        let events = r.add_all([
            (
                Path::new("/a"),
                &on(
                    Boot::Keyboard,
                    node("Board", &format!("{p}/input0"), ids, true, false),
                ),
            ),
            (Path::new("/b"), &media),
        ]);
        assert_eq!(infos(&events).len(), 1);
        assert_eq!(infos(&events)[0].kind, DeviceKind::Keyboard);
    }

    #[test]
    fn removal_waits_for_the_last_node() {
        let mut r = Registry::default();
        let (ids, p) = ((0x1038, 0x184C), "usb-0000:00:14.0-11");
        add(
            &mut r,
            "/e14",
            &node("SteelSeries SteelSeries Rival 3", p, ids, false, true),
        );
        add(
            &mut r,
            "/e15",
            &node(
                "SteelSeries SteelSeries Rival 3 Keyboard",
                p,
                ids,
                true,
                false,
            ),
        );
        assert_eq!(removed(&r.remove(Path::new("/e15"))), Vec::<String>::new());
        assert_eq!(
            removed(&r.remove(Path::new("/e14"))),
            [format!("usb:1038:184c@{p}")]
        );
        assert_eq!(r.remove(Path::new("/e14")), Vec::new(), "already gone");
        assert_eq!(r.snapshot(), Vec::new());
    }

    #[test]
    fn repeated_vendor_names_are_tidied() {
        assert_eq!(
            tidy_name("SteelSeries SteelSeries Rival 3"),
            "SteelSeries Rival 3"
        );
        assert_eq!(tidy_name("  USB   Keyboard "), "USB Keyboard");
        assert_eq!(tidy_name("Logitech G203"), "Logitech G203");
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
