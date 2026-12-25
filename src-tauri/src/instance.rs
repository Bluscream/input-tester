//! One Input Tester per user. A second start hands its command line to the open one and exits
//! (`tauri-plugin-single-instance`: a named mutex on Windows, D-Bus on Linux).

use std::sync::Arc;

use tauri::{AppHandle, Manager, Wry, plugin::TauriPlugin};

use crate::cli::{self, SecondStart};
use crate::state::App;

/// The plugin; register it before any other so a second start exits before doing anything.
pub fn plugin() -> TauriPlugin<Wry> {
    tauri_plugin_single_instance::init(|app, argv, _cwd| on_second_start(app, &argv))
}

/// Runs in the open instance when Input Tester is started again.
fn on_second_start(app: &AppHandle, argv: &[String]) {
    let action = cli::second_start(argv);
    tracing::info!(?action, ?argv, "started again: handled by this window");
    if action == SecondStart::KeySweeper
        && let Some(state) = app.try_state::<Arc<App>>()
    {
        state.open_game();
    }
    bring_to_front(app);
}

fn bring_to_front(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        tracing::warn!("started again, but the main window is gone");
        return;
    };
    for (step, result) in [
        ("unminimize", window.unminimize()),
        ("show", window.show()),
        ("set_focus", window.set_focus()),
    ] {
        if let Err(e) = result {
            tracing::warn!("bringing the window to the front: {step} failed: {e}");
        }
    }
}
