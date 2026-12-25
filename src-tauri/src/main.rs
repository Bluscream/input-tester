//! Input Tester: Tauri shell around `input-tester-core`, `input-tester-capture` and `OpenRGB`.

// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod devices;
mod lighting;
mod openrgb_setup;
mod run;
mod state;
#[cfg(windows)]
mod taskbar_icon;

use std::{path::Path, sync::Arc};

use input_tester_core::Settings;
use tauri::{Manager, RunEvent};

use crate::state::App;

/// The config folder name used before the rename to Input Tester.
const OLD_CONFIG_DIR: &str = "app.rgbkeytest.tester";

/// Copies settings from the pre-rename config folder once, if there are none yet.
fn migrate_settings(dir: &Path, path: &Path) {
    let Some(old) = dir
        .parent()
        .map(|p| p.join(OLD_CONFIG_DIR).join("settings.json"))
    else {
        return;
    };
    if path.exists() || !old.exists() {
        return;
    }
    let copied = std::fs::create_dir_all(dir).and_then(|()| std::fs::copy(&old, path));
    match copied {
        Ok(_) => tracing::info!(from = %old.display(), "migrated settings from the old name"),
        Err(e) => tracing::warn!("migrating settings from {} failed: {e}", old.display()),
    }
}

fn load_settings(path: &Path) -> Settings {
    match std::fs::read_to_string(path) {
        Ok(json) => serde_json::from_str::<Settings>(&json).map_or_else(
            |e| {
                tracing::warn!("{} is invalid, using defaults: {e}", path.display());
                Settings::default()
            },
            Settings::sanitized,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(e) => {
            tracing::warn!("reading {} failed, using defaults: {e}", path.display());
            Settings::default()
        }
    }
}

fn main() -> anyhow::Result<()> {
    // Release builds have no console, so the log also goes to a file (overwritten per start).
    let log_path = std::env::temp_dir().join("input-tester.log");
    let log_file = std::fs::File::create(&log_path).ok();
    let builder = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(false);
    match log_file {
        Some(file) => {
            use tracing_subscriber::fmt::writer::MakeWriterExt;
            builder
                .with_writer(std::io::stderr.and(std::sync::Mutex::new(file)))
                .init();
        }
        None => builder.init(),
    }
    tracing::info!(log = %log_path.display(), "logging");
    // Panics on any thread end up in the log too.
    std::panic::set_hook(Box::new(|info| tracing::error!("panic: {info}")));

    let app = tauri::Builder::default()
        // tao registers raw keyboard input for "device events" by default. With raw keyboard
        // input registered, the process's own low-level keyboard hook received no keys while
        // its window was in front, breaking blocking and the exit combos. The app does not
        // use device events, so turn them off.
        .device_event_filter(tauri::DeviceEventFilter::Always)
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            let path = dir.join("settings.json");
            tracing::info!(settings = %path.display(), "starting");
            migrate_settings(&dir, &path);
            let settings = load_settings(&path);
            app.manage(App::new(app.handle().clone(), path, settings));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::snapshot,
            commands::save_settings,
            commands::start_test,
            commands::stop_test,
            commands::reset_test,
            commands::reconnect,
            commands::web_key,
            commands::select_device,
            commands::set_device_hidden,
            commands::show_hidden,
            commands::skip_device,
            commands::reset_all,
            commands::reload,
            commands::toggle_game,
            commands::toggle_lock,
            commands::toggle_pause,
            commands::game_hint,
            commands::restart_game,
            commands::set_game_window,
            commands::openrgb_setup,
            commands::openrgb_install,
            commands::openrgb_start,
            commands::openrgb_download,
            commands::quit
        ])
        .build(tauri::generate_context!())?;

    app.run(|handle, event| {
        // Closing the window mid-test must still restore the lighting.
        if let RunEvent::ExitRequested {
            api, code: None, ..
        } = event
            && let Some(state) = handle.try_state::<Arc<App>>()
        {
            api.prevent_exit();
            state.quit();
        }
    });
    Ok(())
}
