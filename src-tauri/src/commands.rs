//! Tauri commands invoked by the UI.
// Tauri extracts `State` and deserialized arguments by value; command signatures cannot borrow.
#![allow(clippy::needless_pass_by_value)]

use std::sync::Arc;

use input_tester_core::Settings;
use tauri::{Manager, State};

use crate::openrgb_setup;
use crate::state::{App, Snapshot};

type AppState<'a> = State<'a, Arc<App>>;

#[tauri::command]
pub fn snapshot(app: AppState<'_>) -> Snapshot {
    app.snapshot()
}

#[tauri::command]
pub fn save_settings(app: AppState<'_>, settings: Settings) -> Result<Snapshot, String> {
    app.save_settings(settings).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn start_test(app: AppState<'_>) {
    app.start_test();
}

#[tauri::command]
pub fn stop_test(app: AppState<'_>) {
    app.stop_test();
}

#[tauri::command]
pub fn reset_test(app: AppState<'_>) {
    app.reset_test();
}

#[tauri::command]
pub fn reconnect(app: AppState<'_>) {
    app.reconnect();
}

#[tauri::command]
pub fn web_key(app: AppState<'_>, code: String, down: bool) {
    app.web_key(&code, down);
}

#[tauri::command]
pub fn select_device(app: AppState<'_>, id: String) {
    app.select_device(&id);
}

#[tauri::command]
pub fn set_device_hidden(app: AppState<'_>, id: String, hidden: bool) -> Result<(), String> {
    app.set_device_hidden(&id, hidden)
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn show_hidden(app: AppState<'_>, show: bool) {
    app.show_hidden(show);
}

#[tauri::command]
pub fn skip_device(app: AppState<'_>) {
    app.skip_device();
}

#[tauri::command]
pub fn reset_all(app: AppState<'_>) {
    app.reset_all();
}

#[tauri::command]
pub fn reload(app: AppState<'_>) {
    app.reload();
}

#[tauri::command]
pub fn game_hint(app: AppState<'_>) -> Option<input_tester_core::minesweeper::Hint> {
    app.game_hint()
}

#[tauri::command]
pub fn toggle_pause(app: AppState<'_>) {
    app.toggle_pause();
}

#[tauri::command]
pub fn toggle_lock(app: AppState<'_>) {
    app.toggle_lock();
}

#[tauri::command]
pub fn toggle_game(app: AppState<'_>) {
    app.toggle_game();
}

/// Minesweeper's look for the window: `icon` (PNG bytes drawn by the page) and the title
/// `KeySweeper` while on; the app's own icon and title when `icon` is `None`.
#[tauri::command]
pub fn set_game_window(window: tauri::WebviewWindow, icon: Option<Vec<u8>>) -> Result<(), String> {
    // A 64 px PNG is a few KB; anything far bigger is not what the page draws.
    const MAX_ICON_BYTES: usize = 256 * 1024;
    if icon.as_ref().is_some_and(|png| png.len() > MAX_ICON_BYTES) {
        return Err("icon too large".to_owned());
    }
    let app = window.app_handle();
    let (image, title) = match &icon {
        Some(png) => (
            Some(tauri::image::Image::from_bytes(png).map_err(|e| e.to_string())?),
            "KeySweeper",
        ),
        None => (app.default_window_icon().cloned(), "Input Tester"),
    };
    if let Some(image) = image {
        window.set_icon(image).map_err(|e| e.to_string())?;
    }
    // `set_icon` only covers the title bar; the taskbar shows the big icon.
    #[cfg(windows)]
    {
        let hwnd = window.hwnd().map_err(|e| e.to_string())?;
        crate::taskbar_icon::set(hwnd.0, icon.as_deref())?;
    }
    window.set_title(title).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn restart_game(app: AppState<'_>) {
    app.restart_game();
}

/// Runs blocking work off the main thread.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("{e}"))
}

#[tauri::command]
pub async fn openrgb_setup(app: AppState<'_>) -> Result<openrgb_setup::SetupView, String> {
    let addr = app.openrgb_addr();
    let connected = app.openrgb_answered();
    blocking(move || openrgb_setup::view(addr, connected)).await
}

/// Installs with option `index`, then starts `OpenRGB` and reconnects.
#[tauri::command]
pub async fn openrgb_install(app: AppState<'_>, index: usize) -> Result<String, String> {
    let done = blocking(move || openrgb_setup::install(index)).await??;
    if !done.needs_reboot {
        start_and_reconnect(app.inner().clone()).await?;
    }
    Ok(done.message)
}

#[tauri::command]
pub async fn openrgb_start(app: AppState<'_>) -> Result<(), String> {
    start_and_reconnect(app.inner().clone()).await
}

async fn start_and_reconnect(app: Arc<App>) -> Result<(), String> {
    let addr = app
        .openrgb_addr()
        .ok_or("the OpenRGB host in Settings does not resolve")?;
    blocking(move || openrgb_setup::start(addr)).await??;
    app.reconnect();
    Ok(())
}

#[tauri::command]
pub fn openrgb_download() -> Result<(), String> {
    let url = openrgb_setup::OPENRGB.url.ok_or("no download page")?;
    dep_install::open_url(url).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn quit(app: AppState<'_>) {
    app.quit();
}
