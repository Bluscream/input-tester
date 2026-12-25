//! Windows: swaps the window's big icon (Alt+Tab, unpinned taskbar button), which Tauri does
//! not expose (`WebviewWindow::set_icon` only sets the small, title bar icon), and puts the
//! same icon as an overlay badge on the taskbar button: a pinned button keeps showing its
//! shortcut's icon, and the overlay is the supported way to mark it.
#![allow(
    unsafe_code,
    reason = "Win32 icon FFI, confined to this module; each call has a SAFETY note"
)]

use std::ffi::c_void;
use std::sync::{Mutex, PoisonError};

use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, ICON_BIG, LR_DEFAULTCOLOR, SendMessageW, WM_SETICON,
};

/// Version of the icon resource format `CreateIconFromResourceEx` expects.
const ICON_FORMAT_VERSION: u32 = 0x0003_0000;
/// Pixel size asked for; Windows scales for the taskbar.
const SIZE: i32 = 64;

/// Our icon while swapped in, and the one it replaced (owned by the window; never freed
/// here). Handles as `isize`: raw pointers are not `Send`.
struct Swap {
    previous: isize,
    ours: isize,
}

static SWAP: Mutex<Option<Swap>> = Mutex::new(None);

/// Sets the big icon of `hwnd` from PNG bytes, or puts the original back with `None`.
pub fn set(hwnd: *mut c_void, png: Option<&[u8]>) -> Result<(), String> {
    let mut swap = SWAP.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(png) = png else {
        if let Some(s) = swap.take() {
            overlay(hwnd, None);
            // SAFETY: `hwnd` is the app's live window; `previous` is the handle the window
            // had (or 0 for none), still owned by it. `ours` was created below, is no longer
            // in use once replaced (the overlay was removed above), and is destroyed once.
            unsafe {
                SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, s.previous);
                DestroyIcon(s.ours as *mut c_void);
            }
        }
        return Ok(());
    };
    let len = u32::try_from(png.len()).map_err(|_| "icon too large")?;
    // SAFETY: `png` is a valid buffer of `len` bytes for the duration of the call; the
    // function copies what it needs and returns a new icon handle (or null on failure).
    let icon = unsafe {
        CreateIconFromResourceEx(
            png.as_ptr(),
            len,
            1,
            ICON_FORMAT_VERSION,
            SIZE,
            SIZE,
            LR_DEFAULTCOLOR,
        )
    };
    if icon.is_null() {
        return Err(format!(
            "creating the icon failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `hwnd` is the app's live window and `icon` a valid icon handle; the window
    // uses it until replaced. The returned previous handle is not ours to free.
    let previous = unsafe { SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize) };
    let original = match swap.take() {
        // Already swapped: keep the true original, free our earlier icon (now replaced).
        Some(old) => {
            // SAFETY: `old.ours` was created by this module and was just replaced.
            unsafe { DestroyIcon(old.ours as *mut c_void) };
            old.previous
        }
        None => previous,
    };
    overlay(hwnd, Some(icon));
    *swap = Some(Swap {
        previous: original,
        ours: icon as isize,
    });
    Ok(())
}

/// Sets (or with `None` clears) the taskbar button's overlay badge. Best effort: a failure
/// (no taskbar, COM unavailable) is logged and the big icon still applies.
fn overlay(hwnd: *mut c_void, icon: Option<*mut c_void>) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
    use windows::Win32::UI::WindowsAndMessaging::HICON;
    use windows::core::{PCWSTR, w};

    // SAFETY: COM is initialised on this thread (Tauri runs synchronous commands on the
    // main thread, where WebView2 initialised it). `hwnd` is the app's live window and the
    // icon (if any) a valid handle; the taskbar copies it, and we keep ours alive anyway
    // until the overlay is cleared.
    let result = unsafe {
        CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER).and_then(
            |list| {
                list.HrInit()?;
                let (handle, label) = match icon {
                    Some(i) => (HICON(i), w!("KeySweeper")),
                    None => (HICON::default(), PCWSTR::null()),
                };
                list.SetOverlayIcon(HWND(hwnd), handle, label)
            },
        )
    };
    if let Err(e) = result {
        tracing::warn!("taskbar overlay icon: {e}");
    }
}
