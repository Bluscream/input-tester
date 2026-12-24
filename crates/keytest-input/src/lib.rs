//! System-wide key capture with optional blocking of keyboard and mouse input.
//!
//! One hook per process. Events go to the [`Sender`] given to [`InputHook::start`]; blocking
//! and exit combos can be changed while it runs. Dropping the hook removes it.
//!
//! Backends:
//! - Windows: low-level hooks (`WH_KEYBOARD_LL` / `WH_MOUSE_LL`).
//! - Linux: evdev devices under `/dev/input`, blocked with an exclusive grab (`EVIOCGRAB`).
//!   Works under Wayland and X11 alike; needs read access to the devices (`input` group).
//! - Elsewhere: [`InputError::Unsupported`]; the app reads keys from its own window instead.
//!
//! An exit combo always releases blocking inside the backend itself, so it still frees the
//! machine if the app stops responding.

use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
    mpsc::Sender,
};

use keytest_core::{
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
    /// An enabled exit combo was pressed.
    Exit,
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

/// State shared between the OS callback and the [`InputHook`] handle.
struct Shared {
    running: AtomicBool,
    block_keyboard: AtomicBool,
    block_mouse: AtomicBool,
    ctrl_q: AtomicBool,
    alt_f4: AtomicBool,
    sink: Mutex<Option<Sender<InputEvent>>>,
    detector: Mutex<ComboDetector>,
}

static SHARED: Shared = Shared {
    running: AtomicBool::new(false),
    block_keyboard: AtomicBool::new(false),
    block_mouse: AtomicBool::new(false),
    ctrl_q: AtomicBool::new(false),
    alt_f4: AtomicBool::new(false),
    sink: Mutex::new(None),
    detector: Mutex::new(ComboDetector::new()),
};

#[cfg_attr(
    not(any(windows, target_os = "linux")),
    expect(dead_code, reason = "only real hook backends call into Shared")
)]
impl Shared {
    /// Called by backends for every key event. Returns whether to swallow it.
    ///
    /// An exit combo clears blocking here, before the app even hears about it.
    fn on_key(&self, code: Option<KeyCode>, down: bool) -> bool {
        let combos = ExitCombos {
            ctrl_q: self.ctrl_q.load(Ordering::Relaxed),
            alt_f4: self.alt_f4.load(Ordering::Relaxed),
        };
        let exit = self
            .detector
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .on_key(code, down, combos);
        if exit {
            self.block_keyboard.store(false, Ordering::SeqCst);
            self.block_mouse.store(false, Ordering::SeqCst);
            tracing::info!("exit combo pressed; input blocking released");
        }
        let sink = self.sink.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sink) = sink.as_ref() {
            // A closed receiver means the app is shutting down; nothing left to notify.
            if let Some(code) = code {
                let _ = sink.send(InputEvent::Key { code, down });
            }
            if exit {
                let _ = sink.send(InputEvent::Exit);
            }
        }
        // Swallow the key that completed the combo too, but nothing after it.
        exit || self.block_keyboard.load(Ordering::Relaxed)
    }

    /// Backends that decide per mouse event (rather than per device) read it from here.
    #[cfg(windows)]
    fn swallow_mouse(&self) -> bool {
        self.block_mouse.load(Ordering::Relaxed)
    }

    /// Backends that apply blocking per device (rather than per event) read it from here.
    #[cfg(target_os = "linux")]
    fn blocking(&self) -> Blocking {
        Blocking {
            keyboard: self.block_keyboard.load(Ordering::SeqCst),
            mouse: self.block_mouse.load(Ordering::SeqCst),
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

    /// Installs the hook. Nothing is blocked until [`Self::set_blocking`] says so.
    ///
    /// # Errors
    /// [`InputError::Unsupported`] off Windows, [`InputError::AlreadyRunning`] if a hook
    /// exists, or [`InputError::Install`] if the OS refused.
    pub fn start(sink: Sender<InputEvent>, combos: ExitCombos) -> Result<Self, InputError> {
        if SHARED.running.swap(true, Ordering::SeqCst) {
            return Err(InputError::AlreadyRunning);
        }
        *SHARED.sink.lock().unwrap_or_else(PoisonError::into_inner) = Some(sink);
        SHARED
            .detector
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reset();
        let hook = Self {
            inner: backend::Hook::start().inspect_err(|_| release())?,
        };
        hook.set_combos(combos);
        hook.set_blocking(Blocking::default());
        tracing::info!(backend = Self::BACKEND, "input hook installed");
        Ok(hook)
    }

    pub fn set_blocking(&self, blocking: Blocking) {
        SHARED
            .block_keyboard
            .store(blocking.keyboard, Ordering::SeqCst);
        SHARED.block_mouse.store(blocking.mouse, Ordering::SeqCst);
        self.inner.blocking_changed();
        tracing::info!(
            keyboard = blocking.keyboard,
            mouse = blocking.mouse,
            "input blocking set"
        );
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
    SHARED.block_keyboard.store(false, Ordering::SeqCst);
    SHARED.block_mouse.store(false, Ordering::SeqCst);
    *SHARED.sink.lock().unwrap_or_else(PoisonError::into_inner) = None;
    SHARED.running.store(false, Ordering::SeqCst);
}
