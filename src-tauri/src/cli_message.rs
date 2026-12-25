//! Windows: shows `--help`, `--version` and argument errors in a message box. The release
//! binary is a GUI-subsystem program with no console, so printed text would go nowhere and an
//! unknown argument would exit silently.
#![allow(
    unsafe_code,
    reason = "one MessageBoxW call, confined to this module, with a SAFETY note"
)]

use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MessageBoxW,
};

/// `text` as a NUL-terminated UTF-16 string.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Shows `text` in a modal message box titled "Input Tester" (an error icon if `error`).
pub fn show(text: &str, error: bool) {
    let (text, title) = (wide(text.trim_end()), wide("Input Tester"));
    let icon = if error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    // SAFETY: both strings are NUL-terminated and outlive the call; a null owner window is
    // allowed and makes the box top-level.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | icon,
        );
    }
}
