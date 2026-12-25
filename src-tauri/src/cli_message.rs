//! Windows: shows `--help`, `--version` and argument errors in a message box. The release
//! binary is a GUI-subsystem program with no console, so printed text would go nowhere and an
//! unknown argument would exit silently. When the output does go somewhere (redirected to a
//! file or pipe, as in a script running `--version`), no box is shown: it would block.
#![allow(
    unsafe_code,
    reason = "Win32 calls (standard handle query, MessageBoxW), confined to this module, each with a SAFETY note"
)]

use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType},
    System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE},
    UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
    },
};

/// Whether the standard handle `which` leads somewhere: a file, pipe or console.
fn leads_somewhere(which: u32) -> bool {
    // SAFETY: queries this process's standard handle; no pointers involved.
    let handle = unsafe { GetStdHandle(which) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return false;
    }
    // SAFETY: `handle` is a valid standard handle owned by the process for its lifetime.
    unsafe { GetFileType(handle) != FILE_TYPE_UNKNOWN }
}

/// Whether the printed text already reaches someone: stdout for `--help`/`--version`; for an
/// argument error, stdout or stderr (a script may redirect either).
fn output_goes_somewhere(error: bool) -> bool {
    leads_somewhere(STD_OUTPUT_HANDLE) || (error && leads_somewhere(STD_ERROR_HANDLE))
}

/// `text` as a NUL-terminated UTF-16 string.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Shows `text` in a modal message box titled "Input Tester" (an error icon if `error`), in
/// front of other windows, unless the printed text already reaches a file, pipe or console.
pub fn show(text: &str, error: bool) {
    if output_goes_somewhere(error) {
        return;
    }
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
            MB_OK | icon | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}
