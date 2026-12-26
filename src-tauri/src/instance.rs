//! One Input Tester per user. A second start hands its command line to the open one and exits
//! (`tauri-plugin-single-instance`: a named mutex on Windows, D-Bus on Linux).

use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager, Wry, plugin::TauriPlugin};

use crate::cli::{self, Launch, Mode};
use crate::state::App;

/// How long a second start waits for a first one that is only just starting.
const STARTING_WAIT: Duration = Duration::from_secs(10);

/// The plugin; register it before any other so a second start exits before doing anything.
pub fn plugin() -> TauriPlugin<Wry> {
    tauri_plugin_single_instance::init(|app, argv, _cwd| on_second_start(app, &argv))
}

/// Registered right after [`plugin`]: plugins run before the window is created, so `--stop`
/// and `--quit` with no Input Tester open exit here without showing a window.
pub fn nothing_to_stop(mode: Mode) -> TauriPlugin<Wry> {
    tauri::plugin::Builder::new("nothing-to-stop")
        .setup(move |_app, _api| {
            if mode.needs_running() {
                let text = "input-tester: no Input Tester is open\n";
                eprint!("{text}");
                std::process::exit(1);
            }
            Ok(())
        })
        .build()
}

/// Does what the command line asked for (at launch, or from a second start). `Normal`
/// leaves the current view as it is.
pub fn apply(state: &Arc<App>, launch: &Launch) {
    match launch.mode {
        Mode::Normal => {}
        Mode::KeySweeper(start) => state.open_game(start),
        Mode::Test => state.start_test_when_ready(),
        Mode::Stop => state.stop_all(),
        Mode::Quit => state.quit(),
    }
    if let Some(id) = &launch.device
        && launch.mode != Mode::Quit
    {
        state.select_device_when_listed(id.clone());
    }
}

/// Runs in the open instance when Input Tester is started again.
fn on_second_start(app: &AppHandle, argv: &[String]) {
    let launch = cli::second_start(argv);
    tracing::info!(?launch, ?argv, "started again: handled by this window");
    if launch.startup != cli::Startup::default() {
        tracing::info!("started again: startup options only apply when the window opens");
    }
    if let Some(state) = app.try_state::<Arc<App>>() {
        hand_over(app, &state, &launch);
        return;
    }
    // This window is only just starting (it is reachable before its state exists).
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let deadline = tokio::time::Instant::now() + STARTING_WAIT;
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if let Some(state) = app.try_state::<Arc<App>>() {
                hand_over(&app, &state, &launch);
                return;
            }
        }
        tracing::warn!("started again, but this window never finished starting");
    });
}

fn hand_over(app: &AppHandle, state: &Arc<App>, launch: &Launch) {
    // The window is hidden and about to go: showing it again would only make it flash.
    if state.is_quitting() {
        tracing::info!("started again while quitting: ignored");
        return;
    }
    // To the front first: a test then takes the window over from there.
    if launch.takes_focus() {
        bring_to_front(app);
    }
    apply(state, launch);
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
