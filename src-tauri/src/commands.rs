//! Tauri commands invoked by the UI.
// Tauri extracts `State` and deserialized arguments by value; command signatures cannot borrow.
#![allow(clippy::needless_pass_by_value)]

use std::sync::Arc;

use input_tester_core::Settings;
use tauri::State;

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
pub fn toggle_game(app: AppState<'_>) {
    app.toggle_game();
}

#[tauri::command]
pub fn quit(app: AppState<'_>) {
    app.quit();
}
