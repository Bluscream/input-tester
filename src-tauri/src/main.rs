//! RGB keyboard tester: Tauri shell around `keytest-core`, `keytest-input` and `OpenRGB`.

// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod devices;
mod lighting;
mod state;

use std::{path::Path, sync::Arc};

use keytest_core::Settings;
use tauri::{Manager, RunEvent};

use crate::state::App;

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
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let app = tauri::Builder::default()
        .setup(|app| {
            let path = app.path().app_config_dir()?.join("settings.json");
            tracing::info!(settings = %path.display(), "starting");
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
