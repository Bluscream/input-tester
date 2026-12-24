//! Windows backend: `WH_KEYBOARD_LL` and `WH_MOUSE_LL` hooks on a dedicated message-loop thread.
//!
//! The only module in the workspace allowed to use `unsafe`; every block states its invariant.
#![allow(unsafe_code)] // FFI to user32/kernel32 is the whole purpose of this module.

use std::{
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{GetCurrentProcessId, GetCurrentThreadId},
    },
    UI::Input::KeyboardAndMouse::GetAsyncKeyState,
    UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HC_ACTION,
        KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_EXTENDED, LLKHF_UP, MSG, PostThreadMessageW,
        SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_QUIT,
    },
};

use crate::{InputError, SHARED};

pub(crate) const NAME: &str = "windows-ll-hooks";

/// Per virtual key: its last press reached Windows, so its release must too.
static PASSED_DOWN: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

pub(crate) struct Hook {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Hook {
    pub(crate) fn start() -> Result<Self, InputError> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("input-hook".into())
            .spawn(move || run(&ready_tx))
            .map_err(|e| InputError::Install(e.to_string()))?;
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                thread: Some(thread),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(InputError::Install(
                "hook thread exited during startup".into(),
            )),
        }
    }

    /// The hook procedures read blocking per event, so there is nothing to push.
    #[expect(clippy::unused_self, reason = "same signature as the other backends")]
    pub(crate) fn blocking_changed(&self) {}

    /// The hook procedures read the shared flags per event: nothing to wake.
    #[expect(clippy::unused_self, reason = "same signature as the other backends")]
    pub(crate) fn notifier(&self) -> Box<dyn Fn() + Send> {
        Box::new(|| {})
    }

    /// Moves the hooks back to the front of the system hook chain.
    pub(crate) fn reinstall(&self) {
        // SAFETY: posting a message to a thread id has no memory-safety preconditions.
        unsafe { PostThreadMessageW(self.thread_id, WM_APP_REINSTALL, 0, 0) };
    }

    pub(crate) fn stop(&mut self) {
        // SAFETY: posting a message to a thread id has no memory-safety preconditions; a stale
        // id merely fails, which is fine during shutdown.
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("input hook thread panicked");
        }
    }
}

/// Thread message asking the hook thread to reinstall both hooks.
const WM_APP_REINSTALL: u32 = WM_APP + 1;

type Hooks = (*mut core::ffi::c_void, *mut core::ffi::c_void);

/// Installs both hooks on the calling thread; on failure nothing stays installed.
fn install() -> Result<Hooks, std::io::Error> {
    // SAFETY: plain FFI calls with valid arguments. A null module name returns this process's
    // module handle; the hook procedures are `extern "system"` functions with the exact
    // `HOOKPROC` signature and live for the whole program.
    let (keyboard, mouse) = unsafe {
        let module = GetModuleHandleW(ptr::null());
        (
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0),
            SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0),
        )
    };
    if keyboard.is_null() || mouse.is_null() {
        let err = std::io::Error::last_os_error();
        unhook(keyboard, mouse);
        return Err(err);
    }
    Ok((keyboard, mouse))
}

/// Hook thread body: install both hooks, pump messages until `WM_QUIT`, uninstall.
///
/// Low-level hooks run newest first, and a hook that swallows a key never passes it on. The
/// hook was observed to stop receiving keys while the app's own `WebView2` window had focus
/// (most likely a hook the web view installs in front of ours); a reinstall, requested on
/// focus, puts ours back in front.
fn run(ready: &mpsc::Sender<Result<u32, InputError>>) {
    // SAFETY: no preconditions.
    let thread_id = unsafe { GetCurrentThreadId() };
    let mut hooks = match install() {
        Ok(h) => h,
        Err(e) => {
            // The starter is waiting on this channel; if it is gone there is nobody to tell.
            let _ = ready.send(Err(InputError::Install(e.to_string())));
            return;
        }
    };
    let _ = ready.send(Ok(thread_id));

    // SAFETY: `MSG` is plain data, so all-zero is valid; GetMessageW fills it in.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: `msg` is a valid, writable MSG for the duration of each call.
    while unsafe { GetMessageW(&raw mut msg, ptr::null_mut(), 0, 0) } > 0 {
        if msg.message == WM_APP_REINSTALL {
            // Install the new pair before removing the old one, so no key slips through.
            match install() {
                Ok(new) => {
                    unhook(hooks.0, hooks.1);
                    hooks = new;
                    tracing::debug!("input hooks reinstalled");
                }
                Err(e) => tracing::warn!("reinstalling input hooks failed: {e}"),
            }
        }
    }
    unhook(hooks.0, hooks.1);
}

fn unhook(keyboard: *mut core::ffi::c_void, mouse: *mut core::ffi::c_void) {
    for hook in [keyboard, mouse] {
        if !hook.is_null() {
            // SAFETY: `hook` is a handle returned by SetWindowsHookExW on this thread and has
            // not been unhooked yet.
            unsafe { UnhookWindowsHookEx(hook) };
        }
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    #[allow(clippy::cast_possible_wrap)] // HC_ACTION is 0.
    if code == HC_ACTION as i32 {
        // SAFETY: for WH_KEYBOARD_LL with HC_ACTION, lparam points to a valid KBDLLHOOKSTRUCT
        // for the duration of this call.
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let down = info.flags & LLKHF_UP == 0;
        let extended = info.flags & LLKHF_EXTENDED != 0;
        let key = input_tester_core::keys::from_windows(info.vkCode, info.scanCode, extended);
        let mut swallow = SHARED.on_key(key.map(|k| k.code), down);
        // Ordinary keys may go to our own focused window (which ignores them); system shortcuts
        // and keys the tester does not know (media, volume) stay swallowed.
        if swallow
            && key.is_some()
            && SHARED.may_pass_to_own_window()
            && !is_system_shortcut(info)
            && own_window_in_front()
        {
            swallow = false;
        }
        // Windows tracks key state from what reaches it: a release must follow a press that
        // got through, or the key stays "down" after the test (e.g. the Enter that started it).
        let passed = PASSED_DOWN.get(info.vkCode as usize);
        let release_owed = !down && passed.is_some_and(|p| p.swap(false, Ordering::Relaxed));
        if down
            && !swallow
            && let Some(p) = passed
        {
            p.store(true, Ordering::Relaxed);
        }
        if swallow && !release_owed {
            return 1;
        }
    }
    // SAFETY: forwarding the unmodified arguments to the next hook, as the API requires.
    unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
}

const VK_ESCAPE: u32 = 0x1B;
const VK_TAB: u32 = 0x09;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const VK_APPS: u32 = 0x5D;
const VK_SNAPSHOT: u32 = 0x2C;
const VK_CONTROL: i32 = 0x11;

/// Keys the shell acts on even when another window has focus: Win, anything with Alt held
/// (Alt+Tab, Alt+Esc, Alt+F4, Alt+Space), Ctrl+Esc, Print Screen, the menu key, media keys.
fn is_system_shortcut(info: &KBDLLHOOKSTRUCT) -> bool {
    let alt_held = info.flags & LLKHF_ALTDOWN != 0;
    // Ctrl is never swallowed while our window is in front, so its OS key state is accurate.
    // SAFETY: no preconditions.
    let ctrl_held = unsafe { GetAsyncKeyState(VK_CONTROL) } < 0;
    // 0xA6..=0xB7: browser, volume and media keys — the shell acts on them from any window.
    matches!(
        info.vkCode,
        VK_LWIN | VK_RWIN | VK_APPS | VK_SNAPSHOT | 0xA6..=0xB7
    ) || alt_held
        || (ctrl_held && matches!(info.vkCode, VK_ESCAPE | VK_TAB))
}

/// Whether the foreground window belongs to this process.
fn own_window_in_front() -> bool {
    // SAFETY: plain queries with valid arguments; a null foreground window yields pid 0.
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &raw mut pid);
        !hwnd.is_null() && pid == GetCurrentProcessId()
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    #[allow(clippy::cast_possible_wrap)] // HC_ACTION is 0.
    if code == HC_ACTION as i32 && SHARED.swallow_mouse() {
        return 1;
    }
    // SAFETY: forwarding the unmodified arguments to the next hook, as the API requires.
    unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
}
