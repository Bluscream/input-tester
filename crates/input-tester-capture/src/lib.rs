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
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::{Duration, Instant},
};

pub mod devices;

use input_tester_core::{
    KeyCode,
    combo::{ComboDetector, ExitCombos},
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    Key {
        code: KeyCode,
        down: bool,
    },
    /// An enabled exit combo was pressed during a test.
    Exit,
    /// The failsafe deadline passed during a test; blocking is already released.
    Failsafe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Blocking {
    pub keyboard: bool,
    pub mouse: bool,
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

    /// Releases everything once the failsafe deadline has passed. Cheap; call on every event.
    #[cfg_attr(
        not(any(windows, target_os = "linux")),
        expect(dead_code, reason = "only real hook backends deliver events")
    )]
    fn check_failsafe(&self) {
        if !self.armed.load(Ordering::Relaxed) {
            return;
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
    }

    /// Called by backends for every key event. Returns whether to swallow it.
    ///
    /// An exit combo disarms here, before the app even hears about it. Logging is left to
    /// the app: a blocked log write must never delay the release.
    #[cfg_attr(
        not(any(windows, target_os = "linux")),
        expect(dead_code, reason = "only real hook backends deliver events")
    )]
    fn on_key(&self, code: Option<KeyCode>, down: bool) -> bool {
        self.check_failsafe();
        let armed = self.armed.load(Ordering::SeqCst);
        let exit = armed && {
            let combos = ExitCombos {
                ctrl_q: self.ctrl_q.load(Ordering::Relaxed),
                alt_f4: self.alt_f4.load(Ordering::Relaxed),
            };
            self.detector
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .on_key(code, down, combos)
        };
        let swallow = exit || (armed && self.block_keyboard.load(Ordering::Relaxed));
        if exit {
            self.disarm();
        }
        if let Some(code) = code {
            self.send(InputEvent::Key { code, down });
        }
        if exit {
            self.send(InputEvent::Exit);
        }
        swallow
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
        SHARED.armed.store(true, Ordering::SeqCst);
        self.inner.blocking_changed();
        tracing::info!(
            keyboard = blocking.keyboard,
            mouse = blocking.mouse,
            failsafe_s = failsafe.as_secs(),
            "input armed"
        );
    }

    /// Puts the hook back at the front of the OS hook chain (Windows), e.g. after the app's own
    /// window gained focus and its web view installed a hook in front of ours.
    pub fn reinstall(&self) {
        self.inner.reinstall();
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
