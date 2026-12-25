//! Linux backend: reads every keyboard and mouse under `/dev/input` through evdev and blocks
//! by taking an exclusive grab (`EVIOCGRAB`), which hides the device from the compositor.
//!
//! Sitting below the display server, it behaves the same under Wayland and X11. It needs read
//! access to `/dev/input/event*` (membership in the `input` group, or root). Devices plugged in
//! later are picked up through inotify on `/dev/input`.
//!
//! The kernel drops a grab when its file descriptor closes, so a crash or kill always frees the
//! devices; an exit combo frees them from inside this backend (see [`crate::Shared::on_key`]).

use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    thread::{self, JoinHandle},
};

use evdev::{Device, EventType, KeyCode, RelativeAxisCode};
use futures_util::StreamExt;
use inotify::{Inotify, WatchMask};
use tokio::sync::watch;

use crate::{Blocking, InputError, SHARED, devices::evdev as listed};

pub(crate) const NAME: &str = "linux-evdev";

const INPUT_DIR: &str = "/dev/input";

/// What a device can do; a combined keyboard/mouse receiver is both.
#[derive(Debug, Clone, Copy)]
struct Kind {
    keyboard: bool,
    mouse: bool,
}

impl Kind {
    fn of(dev: &Device) -> Self {
        let keys = dev.supported_keys();
        let has = |k: KeyCode| keys.is_some_and(|set| set.contains(k));
        let rel_x = dev
            .supported_relative_axes()
            .is_some_and(|axes| axes.contains(RelativeAxisCode::REL_X));
        Self {
            keyboard: has(KeyCode::KEY_A) && has(KeyCode::KEY_ENTER),
            mouse: rel_x || has(KeyCode::BTN_LEFT),
        }
    }

    fn is_input(self) -> bool {
        self.keyboard || self.mouse
    }

    fn wants_grab(self, b: Blocking) -> bool {
        (self.keyboard && b.keyboard) || (self.mouse && b.mouse)
    }
}

/// Everything a device task needs, shared by all of them.
#[derive(Clone)]
struct Ctx {
    changed: Arc<watch::Sender<()>>,
    stop: watch::Receiver<bool>,
    /// Device nodes that currently have a task, so a node is never opened twice.
    open: Arc<Mutex<HashSet<PathBuf>>>,
}

impl Ctx {
    /// Starts a task for `dev` unless one already runs for `path`.
    fn spawn(&self, path: PathBuf, dev: Device) {
        self.spawn_all(vec![(path, dev)]);
    }

    /// Starts tasks for input devices not open yet, reporting them to the device list together
    /// (so a device with several nodes is announced once, complete).
    fn spawn_all(&self, devices: Vec<(PathBuf, Device)>) {
        let mut fresh = Vec::new();
        {
            let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            for (path, dev) in devices {
                let kind = Kind::of(&dev);
                if kind.is_input() && open.insert(path.clone()) {
                    fresh.push((path, dev, kind));
                }
            }
        }
        let nodes: Vec<(PathBuf, listed::Node)> = fresh
            .iter()
            .map(|(path, dev, kind)| (path.clone(), describe(path, dev, *kind)))
            .collect();
        listed::nodes_added(&nodes);
        for ((path, dev, kind), (_, node)) in fresh.into_iter().zip(&nodes) {
            tracing::info!(
                path = %path.display(),
                name = %node.name,
                keyboard = kind.keyboard,
                mouse = kind.mouse,
                virtual_device = node.is_virtual(),
                "evdev device"
            );
            tokio::spawn(
                DeviceTask {
                    path,
                    dev,
                    kind,
                    ctx: self.clone(),
                }
                .run(),
            );
        }
    }
}

/// What the device list needs to know about a node.
/// Whether the node has a whole typing block: letters, digits, space and enter.
fn full_keyboard(dev: &Device) -> bool {
    let Some(keys) = dev.supported_keys() else {
        return false;
    };
    let letters_digits = (2u16..=11).chain(16..=25).chain(30..=38).chain(44..=50);
    letters_digits
        .chain([KeyCode::KEY_SPACE.code(), KeyCode::KEY_ENTER.code()])
        .all(|code| keys.contains(KeyCode::new(code)))
}

/// Whether the node is a real pointer: X and Y movement and a left button.
fn full_mouse(dev: &Device) -> bool {
    let rel = dev.supported_relative_axes();
    let has_rel = |a: RelativeAxisCode| rel.is_some_and(|axes| axes.contains(a));
    has_rel(RelativeAxisCode::REL_X)
        && has_rel(RelativeAxisCode::REL_Y)
        && dev
            .supported_keys()
            .is_some_and(|k| k.contains(KeyCode::BTN_LEFT))
}

/// The USB HID boot protocol of the interface a node sits on (1 = keyboard, 2 = mouse, 0 =
/// neither), from sysfs: `/sys/class/input/eventN/device` is the input device, its `device`
/// the HID device, and that one's parent the USB interface. `None` off USB.
fn boot_protocol(path: &Path) -> Option<u8> {
    let event = path.file_name()?;
    let hid = std::fs::canonicalize(
        Path::new("/sys/class/input")
            .join(event)
            .join("device/device"),
    )
    .ok()?;
    let interface = hid.parent()?;
    let read = |name: &str| -> Option<u8> {
        let text = std::fs::read_to_string(interface.join(name)).ok()?;
        u8::from_str_radix(text.trim(), 16).ok()
    };
    // Subclass 1 is "boot interface"; without it the protocol number means nothing.
    match read("bInterfaceSubClass")? {
        1 => read("bInterfaceProtocol"),
        _ => Some(0),
    }
}

fn describe(path: &Path, dev: &Device, kind: Kind) -> listed::Node {
    let id = dev.input_id();
    listed::Node {
        name: dev.name().unwrap_or_default().to_owned(),
        phys: dev.physical_path().unwrap_or_default().to_owned(),
        uniq: dev.unique_name().unwrap_or_default().to_owned(),
        bus: id.bus_type().0,
        vendor: id.vendor(),
        product: id.product(),
        keys: listed::Capability::of(kind.keyboard, full_keyboard(dev)),
        pointer: listed::Capability::of(kind.mouse, full_mouse(dev)),
        boot: boot_protocol(path).map_or(listed::Boot::None, listed::Boot::from_protocol),
    }
}

pub(crate) struct Hook {
    changed: Arc<watch::Sender<()>>,
    open: Arc<Mutex<HashSet<PathBuf>>>,
    stop: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl Hook {
    pub(crate) fn start() -> Result<Self, InputError> {
        // Watch before scanning, so a device plugged in between is not lost (the `open` set
        // drops the duplicate if it shows up in both).
        let inotify = Inotify::init()
            .and_then(|ino| {
                ino.watches()
                    .add(INPUT_DIR, WatchMask::CREATE | WatchMask::ATTRIB)?;
                Ok(ino)
            })
            .map_err(|e| InputError::Install(format!("watching {INPUT_DIR}: {e}")))?;
        // `enumerate` only yields nodes we could open; none at all means no permission.
        let devices: Vec<(PathBuf, Device)> = evdev::enumerate().collect();
        if devices.is_empty() {
            return Err(InputError::Install(
                "cannot read any device under /dev/input. Add your user to the 'input' group \
                 (then log out and back in), or run as root."
                    .into(),
            ));
        }

        let changed = Arc::new(watch::channel(()).0);
        let (stop, stop_rx) = watch::channel(false);
        let open: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
        let ctx = Ctx {
            changed: Arc::clone(&changed),
            stop: stop_rx,
            open: Arc::clone(&open),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .map_err(|e| InputError::Install(format!("starting the input runtime: {e}")))?;
        let thread = thread::Builder::new()
            .name("input-evdev".into())
            .spawn(move || {
                runtime.block_on(async move {
                    ctx.spawn_all(devices);
                    watch_hotplug(inotify, ctx).await;
                });
                // Dropping the runtime cancels the device tasks, closing (and ungrabbing) them.
            })
            .map_err(|e| InputError::Install(e.to_string()))?;
        Ok(Self {
            changed,
            open,
            stop,
            thread: Some(thread),
        })
    }

    /// Wakes every device task so it re-applies its grab (used by the failsafe timer).
    pub(crate) fn notifier(&self) -> Box<dyn Fn() + Send> {
        let changed = Arc::clone(&self.changed);
        Box::new(move || {
            changed.send_replace(());
        })
    }

    pub(crate) fn blocking_changed(&self) {
        self.changed.send_replace(());
    }

    pub(crate) fn stop(&mut self) {
        self.stop.send_replace(true);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("evdev thread panicked");
        }
        // Dropping the runtime cancelled the device tasks before their own cleanup ran.
        let open = std::mem::take(&mut *self.open.lock().unwrap_or_else(PoisonError::into_inner));
        for path in open {
            listed::node_removed(&path);
        }
    }
}

/// Opens `event*` nodes as they appear, until the hook stops.
///
/// udev creates the node first and fixes its permissions a moment later, so a node that cannot
/// be opened on `CREATE` is retried on the `ATTRIB` change that follows.
async fn watch_hotplug(inotify: Inotify, ctx: Ctx) {
    let mut stop = ctx.stop.clone();
    let mut events = match inotify.into_event_stream([0u8; 4096]) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("hotplug watch unavailable: {e}");
            // Keep the existing devices running until stop.
            let _ = stop.changed().await;
            return;
        }
    };
    loop {
        tokio::select! {
            event = events.next() => {
                let Some(event) = event else { return };
                let name = match event {
                    Ok(ev) => ev.name,
                    Err(e) => {
                        tracing::warn!("hotplug watch failed: {e}");
                        continue;
                    }
                };
                let Some(name) = name.filter(|n| n.to_string_lossy().starts_with("event")) else {
                    continue;
                };
                let path = Path::new(INPUT_DIR).join(name);
                match Device::open(&path) {
                    Ok(dev) => ctx.spawn(path, dev),
                    Err(e) => tracing::debug!(path = %path.display(), "not openable yet: {e}"),
                }
            }
            _ = stop.changed() => return,
        }
    }
}

struct DeviceTask {
    path: PathBuf,
    dev: Device,
    kind: Kind,
    ctx: Ctx,
}

impl DeviceTask {
    async fn run(self) {
        let Self {
            path,
            dev,
            kind,
            ctx,
        } = self;
        let mut stream = match dev.into_event_stream() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(path = %path.display(), "cannot stream device: {e}");
                ctx.open
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&path);
                listed::node_removed(&path);
                return;
            }
        };
        let mut on_change = ctx.changed.subscribe();
        let mut stop = ctx.stop.clone();
        // A device plugged in mid-test is blocked straight away.
        let mut grabbed = apply_grab(stream.device_mut(), kind, false, &path);
        loop {
            tokio::select! {
                event = stream.next_event() => {
                    let event = match event {
                        Ok(ev) => ev,
                        Err(e) => {
                            tracing::info!(path = %path.display(), "device gone: {e}");
                            break;
                        }
                    };
                    let before = SHARED.blocking();
                    if kind.keyboard && event.event_type() == EventType::KEY {
                        let key = input_tester_core::keys::from_evdev(event.code());
                        // value: 0 = release, 1 = press, 2 = auto-repeat.
                        let source = listed::key_source(&path);
                        SHARED.on_key(key.map(|k| k.code), event.value() != 0, source.as_ref());
                    } else {
                        SHARED.check_failsafe();
                    }
                    if kind.mouse
                        && let Some(control) =
                            listed::mouse_event(event.event_type().0, event.code(), event.value())
                    {
                        listed::node_input(&path, control);
                    }
                    if SHARED.blocking() != before {
                        // Exit combo or failsafe: release the other devices too.
                        ctx.changed.send_replace(());
                    }
                }
                Ok(()) = on_change.changed() => {}
                _ = stop.changed() => break,
            }
            grabbed = apply_grab(stream.device_mut(), kind, grabbed, &path);
        }
        // Free the slot so the node can be picked up again if it reappears.
        ctx.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&path);
        listed::node_removed(&path);
        // A fast replug can recreate the node before this slot was freed, so its CREATE was
        // dropped as a duplicate; pick it up here instead.
        if !*ctx.stop.borrow()
            && let Ok(dev) = Device::open(&path)
        {
            ctx.spawn(path, dev);
        }
    }
}

/// Grabs or releases the device to match the wanted blocking. Returns the new grab state.
///
/// A keyboard is not grabbed while any of its keys is down: the compositor would never see
/// that key's release and keep repeating it (e.g. the Enter that started the test).
fn apply_grab(dev: &mut Device, kind: Kind, grabbed: bool, path: &Path) -> bool {
    let want = kind.wants_grab(SHARED.blocking());
    if want == grabbed {
        return grabbed;
    }
    if want && kind.keyboard && keys_held(dev) {
        return false; // retried after the next event (the release)
    }
    let result = if want { dev.grab() } else { dev.ungrab() };
    match result {
        Ok(()) => {
            tracing::info!(path = %path.display(), grabbed = want, "evdev grab changed");
            want
        }
        Err(e) => {
            tracing::warn!(path = %path.display(), "evdev grab change failed: {e}");
            grabbed
        }
    }
}

fn keys_held(dev: &Device) -> bool {
    dev.get_key_state().map_or_else(
        |e: io::Error| {
            tracing::warn!("reading key state failed: {e}");
            false
        },
        |held| held.iter().next().is_some(),
    )
}
