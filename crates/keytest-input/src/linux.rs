//! Linux backend: reads every keyboard and mouse under `/dev/input` through evdev and blocks
//! by taking an exclusive grab (`EVIOCGRAB`), which hides the device from the compositor.
//!
//! Sitting below the display server, it behaves the same under Wayland and X11. It needs read
//! access to `/dev/input/event*` (membership in the `input` group, or root).
//!
//! The kernel drops a grab when its file descriptor closes, so a crash or kill always frees the
//! devices; an exit combo frees them from inside this backend (see [`crate::Shared::on_key`]).

use std::{
    io,
    path::PathBuf,
    sync::Arc,
    thread::{self, JoinHandle},
};

use evdev::{Device, EventType, KeyCode, RelativeAxisCode};
use tokio::sync::watch;

use crate::{Blocking, InputError, SHARED};

pub(crate) const NAME: &str = "linux-evdev";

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

    fn wants_grab(self, b: Blocking) -> bool {
        (self.keyboard && b.keyboard) || (self.mouse && b.mouse)
    }
}

pub(crate) struct Hook {
    changed: Arc<watch::Sender<()>>,
    stop: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl Hook {
    pub(crate) fn start() -> Result<Self, InputError> {
        let devices: Vec<(PathBuf, Device, Kind)> = evdev::enumerate()
            .map(|(path, dev)| {
                let kind = Kind::of(&dev);
                (path, dev, kind)
            })
            .filter(|(_, _, k)| k.keyboard || k.mouse)
            .collect();
        if !devices.iter().any(|(_, _, k)| k.keyboard) {
            return Err(InputError::Install(
                "no readable keyboard under /dev/input. Add your user to the 'input' group \
                 (then log out and back in), or run as root."
                    .into(),
            ));
        }
        for (path, dev, kind) in &devices {
            tracing::info!(
                path = %path.display(),
                name = dev.name().unwrap_or("?"),
                keyboard = kind.keyboard,
                mouse = kind.mouse,
                "evdev device"
            );
        }

        let changed = Arc::new(watch::channel(()).0);
        let (stop, _) = watch::channel(false);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .map_err(|e| InputError::Install(format!("starting the input runtime: {e}")))?;
        let tasks: Vec<_> = devices
            .into_iter()
            .map(|(path, dev, kind)| DeviceTask {
                path,
                dev,
                kind,
                changed: Arc::clone(&changed),
                stop: stop.subscribe(),
            })
            .collect();
        let thread = thread::Builder::new()
            .name("input-evdev".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let handles: Vec<_> =
                        tasks.into_iter().map(|t| tokio::spawn(t.run())).collect();
                    for h in handles {
                        if let Err(e) = h.await {
                            tracing::error!("evdev task failed: {e}");
                        }
                    }
                });
            })
            .map_err(|e| InputError::Install(e.to_string()))?;
        Ok(Self {
            changed,
            stop,
            thread: Some(thread),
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
    }
}

struct DeviceTask {
    path: PathBuf,
    dev: Device,
    kind: Kind,
    changed: Arc<watch::Sender<()>>,
    stop: watch::Receiver<bool>,
}

impl DeviceTask {
    async fn run(self) {
        let Self {
            path,
            dev,
            kind,
            changed,
            mut stop,
        } = self;
        let mut on_change = changed.subscribe();
        let mut stream = match dev.into_event_stream() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(path = %path.display(), "cannot stream device: {e}");
                return;
            }
        };
        let mut grabbed = false;
        loop {
            tokio::select! {
                event = stream.next_event() => {
                    let event = match event {
                        Ok(ev) => ev,
                        Err(e) => {
                            tracing::info!(path = %path.display(), "device gone: {e}");
                            return;
                        }
                    };
                    if kind.keyboard && event.event_type() == EventType::KEY {
                        let before = SHARED.blocking();
                        let key = keytest_core::keys::from_evdev(event.code());
                        // value: 0 = release, 1 = press, 2 = auto-repeat.
                        SHARED.on_key(key.map(|k| k.code), event.value() != 0);
                        if SHARED.blocking() != before {
                            changed.send_replace(()); // exit combo: tell the other devices
                        }
                    }
                }
                Ok(()) = on_change.changed() => {}
                _ = stop.changed() => return,
            }
            grabbed = apply_grab(stream.device_mut(), kind, grabbed, &path);
        }
    }
}

/// Grabs or releases the device to match the wanted blocking. Returns the new grab state.
///
/// A keyboard is not grabbed while any of its keys is down: the compositor would never see
/// that key's release and keep repeating it (e.g. the Enter that started the test).
fn apply_grab(dev: &mut Device, kind: Kind, grabbed: bool, path: &std::path::Path) -> bool {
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
