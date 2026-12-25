//! System-wide key capture with optional blocking of keyboard and mouse input.
//!
//! One hook per process. Events go to the [`Sender`] given to [`InputHook::start`]. The hook
//! only observes until [`InputHook::arm`] starts a test; only then are exit combos detected and
//! input blocked. Dropping the hook removes it.
//!
//! Backends:
//! - Windows: low-level hooks (`WH_KEYBOARD_LL` / `WH_MOUSE_LL`).
//! - Linux: evdev devices under `/dev/input`, blocked with an exclusive grab (`EVIOCGRAB`).
//!   Works under Wayland and X11 alike; needs read access to the devices (`input` group).
//! - Elsewhere: [`InputError::Unsupported`]; the app reads keys from its own window instead.
//!
//! Two releases live inside the backend itself, so they still free the machine if the app
//! stops responding: an exit combo, and a failsafe deadline checked on every input event.

use std::{
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::Sender,
    },
    time::{Duration, Instant},
};

pub mod devices;

use input_tester_core::{
    KeyCode,
    combo::{Combo, ComboDetector, ExitCombos},
    device::DeviceId,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as backend;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as backend;

#[cfg(not(any(windows, target_os = "linux")))]
mod unsupported;
#[cfg(not(any(windows, target_os = "linux")))]
use unsupported as backend;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    Key {
        code: KeyCode,
        down: bool,
        /// The listed device the key came from, where the backend can tell (Linux evdev reads
        /// each device separately; the Windows hook and remapper output cannot be attributed).
        source: Option<DeviceId>,
    },
    /// An enabled exit combo was pressed during a test.
    Exit,
    /// The failsafe deadline passed during a test; blocking is already released.
    Failsafe,
    /// Alt+S during a test: skip the device under test.
    Skip,
    /// Alt+R during a test: reset the progress of the device under test.
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Blocking {
    pub keyboard: bool,
    pub mouse: bool,
    /// Let ordinary keys through while the app's own window is in front (Windows).
    pub focus_passthrough: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum InputError {
    #[error("system-wide input capture is not supported on this platform yet")]
    Unsupported,
    #[error("an input hook is already running in this process")]
    AlreadyRunning,
    #[error("installing the input hook failed: {0}")]
    Install(String),
}

/// State shared between the OS callbacks and the [`InputHook`] handle.
struct Shared {
    running: AtomicBool,
    /// A test is running: detect exit combos and apply blocking.
    armed: AtomicBool,
    block_keyboard: AtomicBool,
    block_mouse: AtomicBool,
    ctrl_q: AtomicBool,
    alt_f4: AtomicBool,
    deadline: Mutex<Option<Instant>>,
    /// Bumped on every arm, so a failsafe timer only acts on the test that started it.
    arm_id: AtomicU64,
    focus_passthrough: AtomicBool,
    sink: Mutex<Option<Sender<InputEvent>>>,
    detector: Mutex<ComboDetector>,
}

static SHARED: Shared = Shared {
    running: AtomicBool::new(false),
    armed: AtomicBool::new(false),
    block_keyboard: AtomicBool::new(false),
    block_mouse: AtomicBool::new(false),
    ctrl_q: AtomicBool::new(false),
    alt_f4: AtomicBool::new(false),
    deadline: Mutex::new(None),
    arm_id: AtomicU64::new(0),
    focus_passthrough: AtomicBool::new(false),
    sink: Mutex::new(None),
    detector: Mutex::new(ComboDetector::new()),
};

impl Shared {
    fn send(&self, event: InputEvent) {
        let sink = self.sink.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sink) = sink.as_ref() {
            // A closed receiver means the app is shutting down; nothing left to notify.
            let _ = sink.send(event);
        }
    }

    fn disarm(&self) {
        self.armed.store(false, Ordering::SeqCst);
        self.block_keyboard.store(false, Ordering::SeqCst);
        self.block_mouse.store(false, Ordering::SeqCst);
        *self.deadline.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Releases everything once the failsafe deadline has passed; returns whether it did.
    /// Cheap: called on every input event and by the failsafe timer.
    fn check_failsafe(&self) -> bool {
        if !self.armed.load(Ordering::Relaxed) {
            return false;
        }
        let expired = self
            .deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|d| Instant::now() >= d);
        if expired {
            self.disarm();
            self.send(InputEvent::Failsafe);
        }
        expired
    }

    /// Called by backends for every key event. Returns whether to swallow it.
    ///
    /// An exit combo disarms here, before the app even hears about it. Logging is left to
    /// the app: a blocked log write must never delay the release.
    #[cfg_attr(
        not(any(windows, target_os = "linux")),
        expect(dead_code, reason = "only real hook backends deliver events")
    )]
    fn on_key(&self, code: Option<KeyCode>, down: bool, source: Option<&DeviceId>) -> bool {
        self.check_failsafe();
        let armed = self.armed.load(Ordering::SeqCst);
        let combo = if armed {
            let combos = ExitCombos {
                ctrl_q: self.ctrl_q.load(Ordering::Relaxed),
                alt_f4: self.alt_f4.load(Ordering::Relaxed),
            };
            self.detector
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .on_key(code, down, combos)
        } else {
            None
        };
        // The key that completes a shortcut is always swallowed.
        let swallow = combo.is_some() || (armed && self.block_keyboard.load(Ordering::Relaxed));
        if combo == Some(Combo::Exit) {
            self.disarm();
        }
        if let Some(code) = code {
            self.send(InputEvent::Key {
                code,
                down,
                source: source.cloned(),
            });
        }
        match combo {
            Some(Combo::Exit) => self.send(InputEvent::Exit),
            Some(Combo::Skip) => self.send(InputEvent::Skip),
            Some(Combo::Reset) => self.send(InputEvent::Reset),
            None => {}
        }
        swallow
    }

    /// Whether a swallowed key may pass to the app's own focused window instead: only while
    /// still armed (so the key that completed an exit combo stays swallowed) and if enabled.
    #[cfg(windows)]
    fn may_pass_to_own_window(&self) -> bool {
        self.armed.load(Ordering::SeqCst) && self.focus_passthrough.load(Ordering::Relaxed)
    }

    /// Backends that decide per mouse event (rather than per device) read it from here.
    #[cfg(windows)]
    fn swallow_mouse(&self) -> bool {
        self.check_failsafe();
        self.armed.load(Ordering::Relaxed) && self.block_mouse.load(Ordering::Relaxed)
    }

    /// Backends that apply blocking per device (rather than per event) read it from here.
    #[cfg(target_os = "linux")]
    fn blocking(&self) -> Blocking {
        let armed = self.armed.load(Ordering::SeqCst);
        Blocking {
            keyboard: armed && self.block_keyboard.load(Ordering::SeqCst),
            mouse: armed && self.block_mouse.load(Ordering::SeqCst),
            // Windows-only: the evdev grab cannot pass keys to one window.
            focus_passthrough: false,
        }
    }
}

/// A running system-wide hook. Dropping it uninstalls the hook.
pub struct InputHook {
    inner: backend::Hook,
}

impl InputHook {
    /// Name of the compiled-in backend, for logging.
    pub const BACKEND: &'static str = backend::NAME;

    /// Installs the hook in observe-only mode.
    ///
    /// # Errors
    /// [`InputError::Unsupported`] on platforms without a backend, [`InputError::AlreadyRunning`]
    /// if a hook exists, or [`InputError::Install`] if the OS refused.
    pub fn start(sink: Sender<InputEvent>, combos: ExitCombos) -> Result<Self, InputError> {
        if SHARED.running.swap(true, Ordering::SeqCst) {
            return Err(InputError::AlreadyRunning);
        }
        SHARED.disarm();
        *SHARED.sink.lock().unwrap_or_else(PoisonError::into_inner) = Some(sink);
        let hook = Self {
            inner: backend::Hook::start().inspect_err(|_| release())?,
        };
        hook.set_combos(combos);
        tracing::info!(backend = Self::BACKEND, "input hook installed");
        Ok(hook)
    }

    /// Starts a test: exit combos become live and `blocking` applies until [`Self::disarm`],
    /// an exit combo, or `failsafe` elapses.
    pub fn arm(&self, blocking: Blocking, failsafe: Duration) {
        // Hard limit regardless of what the caller asks for: input is never held longer.
        let failsafe = failsafe.min(Duration::from_secs(u64::from(
            input_tester_core::settings::MAX_FAILSAFE_SECONDS,
        )));
        SHARED
            .detector
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reset();
        *SHARED
            .deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + failsafe);
        SHARED
            .block_keyboard
            .store(blocking.keyboard, Ordering::SeqCst);
        SHARED.block_mouse.store(blocking.mouse, Ordering::SeqCst);
        SHARED
            .focus_passthrough
            .store(blocking.focus_passthrough, Ordering::SeqCst);
        SHARED.armed.store(true, Ordering::SeqCst);
        let arm_id = SHARED.arm_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.inner.blocking_changed();
        // Release on time even when no input arrives (the per-event check alone would wait for
        // the next key) and even if the app's own threads are stuck.
        let notify = self.inner.notifier();
        let spawned = std::thread::Builder::new()
            .name("input-failsafe".into())
            .spawn(move || {
                std::thread::sleep(failsafe);
                if SHARED.arm_id.load(Ordering::SeqCst) == arm_id && SHARED.check_failsafe() {
                    notify();
                }
            });
        if let Err(e) = spawned {
            // The per-event check still enforces the deadline.
            tracing::warn!("failsafe timer not started: {e}");
        }
        tracing::info!(
            keyboard = blocking.keyboard,
            mouse = blocking.mouse,
            failsafe_s = failsafe.as_secs(),
            "input armed"
        );
    }

    /// Changes what is blocked during a running test, keeping its failsafe deadline (a run over
    /// several devices must not extend it). No effect when not armed.
    pub fn update_blocking(&self, blocking: Blocking) {
        if !SHARED.armed.load(Ordering::SeqCst) {
            return;
        }
        SHARED
            .block_keyboard
            .store(blocking.keyboard, Ordering::SeqCst);
        SHARED.block_mouse.store(blocking.mouse, Ordering::SeqCst);
        SHARED
            .focus_passthrough
            .store(blocking.focus_passthrough, Ordering::SeqCst);
        self.inner.blocking_changed();
        tracing::info!(
            keyboard = blocking.keyboard,
            mouse = blocking.mouse,
            "input blocking updated"
        );
    }

    /// Ends a test: back to observing only.
    pub fn disarm(&self) {
        SHARED.disarm();
        self.inner.blocking_changed();
        tracing::info!("input disarmed");
    }

    pub fn set_combos(&self, combos: ExitCombos) {
        SHARED.ctrl_q.store(combos.ctrl_q, Ordering::SeqCst);
        SHARED.alt_f4.store(combos.alt_f4, Ordering::SeqCst);
    }
}

impl Drop for InputHook {
    fn drop(&mut self) {
        self.inner.stop();
        release();
        tracing::info!("input hook removed");
    }
}

fn release() {
    SHARED.disarm();
    *SHARED.sink.lock().unwrap_or_else(PoisonError::into_inner) = None;
    SHARED.running.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    // The shared state is process-wide; this is the only test that touches it.
    #[test]
    fn failsafe_releases_only_after_the_deadline() {
        let (tx, rx) = std::sync::mpsc::channel();
        *SHARED.sink.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
        SHARED.block_keyboard.store(true, Ordering::SeqCst);
        SHARED.armed.store(true, Ordering::SeqCst);

        *SHARED
            .deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some(Instant::now() + Duration::from_secs(60));
        assert!(!SHARED.check_failsafe(), "not yet due");
        assert!(SHARED.armed.load(Ordering::SeqCst));

        *SHARED
            .deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now()); // "now" counts as due
        assert!(SHARED.check_failsafe(), "due: released");
        assert!(!SHARED.armed.load(Ordering::SeqCst));
        assert!(!SHARED.block_keyboard.load(Ordering::SeqCst));
        assert_eq!(rx.try_recv().ok(), Some(InputEvent::Failsafe));
        assert!(
            !SHARED.check_failsafe(),
            "already released: nothing more to do"
        );
        release();
    }
}
