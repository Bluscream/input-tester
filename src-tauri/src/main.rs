//! Input Tester: Tauri shell around `input-tester-core`, `input-tester-capture` and `OpenRGB`.

// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;
#[cfg(windows)]
mod cli_message;
mod commands;
mod devices;
mod hidraw;
mod instance;
mod lighting;
mod openrgb_setup;
mod run;
mod state;
#[cfg(windows)]
mod taskbar_icon;

use std::{
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use input_tester_core::Settings;
use tauri::{Manager, RunEvent};

use crate::cli::Cli;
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

/// Whether this program is the one inside the `AppImage` mounted at `appdir`. The variables of an
/// `AppImage` alone say little: every program started from inside another one inherits them.
fn runs_from_appimage(exe: &Path, appdir: Option<OsString>) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
    appdir
        .map(PathBuf::from)
        .is_some_and(|dir| dir.is_absolute() && real(exe).starts_with(real(&dir)))
}

/// The `--config-dir` folder as an absolute path. A relative one is meant from where the user
/// started the app: an `AppImage` changes into its own (read-only, temporary) mount before the
/// app runs and leaves that folder in `OWD`.
fn config_dir(
    dir: &Path,
    in_appimage: bool,
    original_dir: Option<OsString>,
) -> std::io::Result<PathBuf> {
    let started_in = original_dir
        .filter(|_| in_appimage)
        .map(PathBuf::from)
        .filter(|d| d.is_absolute());
    std::path::absolute(started_in.map_or_else(|| dir.to_owned(), |d| d.join(dir)))
}

/// Where the log goes on Linux: `$XDG_STATE_HOME/input-tester`, else `~/.local/state/…`.
/// A relative `XDG_STATE_HOME` is ignored, as the XDG spec says.
fn xdg_log_dir(state_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute = |v: OsString| Some(PathBuf::from(v)).filter(|p| p.is_absolute());
    state_home
        .and_then(absolute)
        .or_else(|| home.and_then(absolute).map(|h| h.join(".local/state")))
        .map(|dir| dir.join("input-tester"))
}

/// The log file: the XDG state folder on Linux, the temp folder elsewhere (Windows:
/// `%TEMP%`) and as the fallback when the state folder cannot be created.
fn log_path() -> PathBuf {
    const NAME: &str = "input-tester.log";
    if cfg!(target_os = "linux")
        && let Some(dir) = xdg_log_dir(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
        && std::fs::create_dir_all(&dir).is_ok()
    {
        return dir.join(NAME);
    }
    std::env::temp_dir().join(NAME)
}

/// Quits through the normal path (restore the lighting, release input) on SIGTERM, SIGINT or
/// SIGHUP, as closing the window does. A second signal at least [`FORCE_AFTER`] later exits at
/// once; the kernel still drops any input grab then, only the lighting stays as the app left it.
#[cfg(unix)]
fn quit_on_signals(handle: tauri::AppHandle) {
    use tokio::signal::unix::{SignalKind, signal};
    tauri::async_runtime::spawn(async move {
        let streams = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
            signal(SignalKind::hangup()),
        );
        let (Ok(mut term), Ok(mut int), Ok(mut hup)) = streams else {
            tracing::warn!("signal handlers unavailable; lighting is not restored on kill");
            return;
        };
        let mut first: Option<std::time::Instant> = None;
        loop {
            let name = tokio::select! {
                _ = term.recv() => "SIGTERM",
                _ = int.recv() => "SIGINT",
                _ = hup.recv() => "SIGHUP",
            };
            let now = std::time::Instant::now();
            if let Some(first) = first {
                if forces_exit(first, now) {
                    tracing::warn!(signal = name, "second signal: exiting now");
                    std::process::exit(1);
                }
                tracing::info!(signal = name, "signal during shutdown ignored");
                continue;
            }
            first = Some(now);
            tracing::info!(signal = name, "quitting: restoring lighting first");
            let handle = handle.clone();
            // `quit` waits for the lighting worker, so keep it off the async threads.
            tauri::async_runtime::spawn_blocking(move || {
                if let Some(state) = handle.try_state::<Arc<App>>() {
                    state.quit();
                } else {
                    handle.exit(0);
                }
            });
        }
    });
}

/// How long after the first quit signal another one forces an immediate exit. Shorter gaps are
/// one event delivered twice (Ctrl+C or `timeout` signal the whole process group).
#[cfg(unix)]
const FORCE_AFTER: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether a quit signal at `now` should skip the orderly shutdown started at `first`.
#[cfg(unix)]
fn forces_exit(first: std::time::Instant, now: std::time::Instant) -> bool {
    now.saturating_duration_since(first) >= FORCE_AFTER
}

/// The log file once it is open (shared by every clone); until then lines reach stderr only.
#[derive(Clone, Default)]
struct LateFile(Arc<Mutex<Option<std::fs::File>>>);

impl LateFile {
    fn file(&self) -> MutexGuard<'_, Option<std::fs::File>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Creates (truncates) the log file and sends the log there from now on.
    fn open(&self) {
        let path = log_path();
        match std::fs::File::create(&path) {
            Ok(file) => {
                *self.file() = Some(file);
                tracing::info!(log = %path.display(), "logging");
            }
            Err(e) => tracing::warn!("cannot write the log to {}: {e}", path.display()),
        }
    }
}

impl Write for LateFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.file().as_mut().map_or(Ok(buf.len()), |f| f.write(buf))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file().as_mut().map_or(Ok(()), Write::flush)
    }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // `--help`, `--version` and refused arguments return here, before the single-instance
    // check, so they never reach an Input Tester that is already open.
    let launch = match cli::parse(&args) {
        Cli::Run(launch) => launch,
        Cli::Print(text) => {
            print!("{text}");
            // No console on Windows (GUI subsystem): show it instead.
            #[cfg(windows)]
            cli_message::show(&text, false);
            return Ok(());
        }
        Cli::Fail(text) => {
            eprint!("{text}");
            #[cfg(windows)]
            cli_message::show(&text, true);
            std::process::exit(2);
        }
    };
    // Release builds have no console, so the log also goes to a file (overwritten per start),
    // opened in `setup`: a second start exits before that and leaves the open one's log alone.
    let log_file = LateFile::default();
    {
        use tracing_subscriber::fmt::writer::MakeWriterExt;
        let writer = log_file.clone();
        // `--log-level` (already checked by the parser), else `RUST_LOG`, else info.
        let filter = launch
            .startup
            .log_level
            .as_deref()
            .and_then(|f| tracing_subscriber::EnvFilter::try_new(f).ok())
            .or_else(|| tracing_subscriber::EnvFilter::try_from_default_env().ok())
            .unwrap_or_else(|| "info".into());
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(std::io::stderr.and(move || writer.clone()))
            .init();
    }
    // Panics on any thread end up in the log too.
    std::panic::set_hook(Box::new(|info| tracing::error!("panic: {info}")));

    let app = tauri::Builder::default()
        // First, so a second start hands over its arguments and exits before anything else.
        .plugin(instance::plugin())
        .plugin(instance::nothing_to_stop(launch.mode))
        // tao registers raw keyboard input for "device events" by default. With raw keyboard
        // input registered, the process's own low-level keyboard hook received no keys while
        // its window was in front, breaking blocking and the exit combos. The app does not
        // use device events, so turn them off.
        .device_event_filter(tauri::DeviceEventFilter::Always)
        // `--minimized`: once the page has loaded (minimizing in `setup` comes before the
        // window is first shown, which undoes it); later reloads leave the window alone.
        .on_page_load({
            let pending = std::sync::atomic::AtomicBool::new(launch.startup.minimized);
            move |webview, payload| {
                use std::sync::atomic::Ordering;
                if payload.event() == tauri::webview::PageLoadEvent::Finished
                    && pending.swap(false, Ordering::SeqCst)
                    && let Err(e) = webview.window().minimize()
                {
                    tracing::warn!("--minimized: {e}");
                }
            }
        })
        .setup(move |app| {
            // Plugins have run: this is the only instance.
            log_file.open();
            let startup = &launch.startup;
            let dir = match &startup.config_dir {
                Some(dir) => config_dir(
                    dir,
                    std::env::current_exe()
                        .is_ok_and(|exe| runs_from_appimage(&exe, std::env::var_os("APPDIR"))),
                    std::env::var_os("OWD"),
                )?,
                None => app.path().app_config_dir()?,
            };
            let path = dir.join("settings.json");
            tracing::info!(settings = %path.display(), ?launch, "starting");
            // A folder of its own (`--config-dir`) starts fresh, not from the old name's.
            if startup.config_dir.is_none() {
                migrate_settings(&dir, &path);
            }
            let settings = load_settings(&path);
            let state = App::new(app.handle().clone(), path, settings, startup.no_openrgb);
            instance::apply(&state, &launch);
            app.manage(state);
            #[cfg(unix)]
            quit_on_signals(app.handle().clone());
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

#[cfg(test)]
mod tests {
    use super::*;

    fn os(s: &str) -> OsString {
        OsString::from(s)
    }

    /// `path` (starting with `/`) as an absolute path of the platform the test runs on: on
    /// Windows a path without a drive is not absolute.
    fn abs(path: &str) -> String {
        let drive = if cfg!(windows) { "C:" } else { "" };
        format!("{drive}{path}")
    }

    #[cfg(unix)]
    #[test]
    fn only_a_later_second_signal_forces_exit() {
        let first = std::time::Instant::now();
        assert!(
            !forces_exit(first, first),
            "a group-wide signal arrives twice at once"
        );
        assert!(!forces_exit(
            first,
            first + std::time::Duration::from_millis(300)
        ));
        assert!(forces_exit(first, first + FORCE_AFTER));
    }

    #[test]
    fn log_lines_before_the_file_opens_are_accepted() {
        let mut late = LateFile::default();
        assert_eq!(late.write(b"early line\n").ok(), Some(11));
        assert!(late.flush().is_ok());
    }

    #[test]
    fn a_relative_config_dir_counts_from_where_the_app_was_started() {
        let owd = || Some(os(&abs("/home/u/games")));
        let dir = |d: &str, appimage| config_dir(Path::new(d), appimage, owd()).ok();
        assert_eq!(
            dir("cfg", true),
            Some(PathBuf::from(abs("/home/u/games/cfg")))
        );
        assert_eq!(
            dir(&abs("/etc/x"), true),
            Some(PathBuf::from(abs("/etc/x")))
        );
        // Not an AppImage (or an odd `OWD`): the current folder.
        let here = std::path::absolute("cfg").ok();
        assert_eq!(dir("cfg", false), here);
        assert_eq!(config_dir(Path::new("cfg"), true, None).ok(), here);
        assert_eq!(config_dir(Path::new("cfg"), true, Some(os("x"))).ok(), here);
    }

    #[test]
    fn only_the_program_inside_the_appimage_runs_from_it() {
        let exe = abs("/tmp/.mount_x/usr/bin/input-tester");
        let runs =
            |appdir: Option<String>| runs_from_appimage(Path::new(&exe), appdir.as_deref().map(os));
        assert!(runs(Some(abs("/tmp/.mount_x"))));
        assert!(
            !runs(Some(abs("/tmp/.mount_other"))),
            "started from another"
        );
        assert!(!runs(Some(abs("/tmp/.mount_"))), "whole folder names");
        assert!(!runs(Some(String::new())));
        assert!(!runs(None));
    }

    #[test]
    fn xdg_state_home_wins() {
        assert_eq!(
            xdg_log_dir(Some(os(&abs("/x/state"))), Some(os(&abs("/home/u")))),
            Some(PathBuf::from(abs("/x/state/input-tester")))
        );
    }

    #[test]
    fn falls_back_to_home_local_state() {
        let expected = Some(PathBuf::from(abs("/home/u/.local/state/input-tester")));
        assert_eq!(xdg_log_dir(None, Some(os(&abs("/home/u")))), expected);
        assert_eq!(
            xdg_log_dir(Some(os("relative/state")), Some(os(&abs("/home/u")))),
            expected,
            "a relative XDG_STATE_HOME is ignored"
        );
    }

    #[test]
    fn nothing_usable() {
        assert_eq!(xdg_log_dir(None, None), None);
        assert_eq!(xdg_log_dir(Some(os("")), Some(os("rel"))), None);
    }
}
