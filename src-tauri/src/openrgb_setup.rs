//! Finding, installing and starting `OpenRGB` when the app cannot connect to it.
//!
//! Found, in this order: an SDK server that answers (or a device the lighting worker already
//! talks to), a systemd user unit `openrgb.service` (Linux), a Flatpak, a binary on `PATH` (or
//! the Windows install paths), then an `AppImage` in the usual folders (`~/AppImages`,
//! `~/Applications`, `~/.local/bin`). Starting prefers the unit, so a user's own service setup
//! (arguments, environment, restart policy) is used; files must be ELF programs (an `AppImage`
//! is one), never launcher scripts.

use std::ffi::OsStr;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use dep_install::{Dependency, Elevation, Host, InstallPlan, Manager, Probe};
use serde::Serialize;

pub const OPENRGB: Dependency = Dependency {
    name: "OpenRGB",
    probes: &[
        Probe::Env("ProgramFiles", "OpenRGB/OpenRGB.exe"),
        Probe::Env("LOCALAPPDATA", "Microsoft/WinGet/Links/OpenRGB.exe"),
        Probe::Env("LOCALAPPDATA", "Programs/OpenRGB/OpenRGB.exe"),
        Probe::Flatpak("org.openrgb.OpenRGB"),
        Probe::Binary("openrgb"),
        Probe::Binary("OpenRGB"),
    ],
    packages: &[
        (Manager::Winget, "OpenRGB.OpenRGB"),
        (Manager::Flatpak, "org.openrgb.OpenRGB"),
        (Manager::Apt, "openrgb"),
        (Manager::Dnf, "openrgb"),
        (Manager::Pacman, "openrgb"),
        (Manager::RpmOstree, "openrgb"),
    ],
    url: Some("https://openrgb.org/releases.html"),
    post_install: Some("If keys stay dark, enable \"Start Server\" in OpenRGB's SDK Server tab."),
};

/// What the UI shows when `OpenRGB` is unreachable.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupView {
    /// Its SDK server answers already: nothing to install or start.
    running: bool,
    installed: bool,
    plans: Vec<PlanView>,
    url: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanView {
    manager: String,
    command: String,
    needs_reboot: bool,
}

fn plans() -> Vec<InstallPlan> {
    OPENRGB.plan(&Host::detect())
}

/// Folders searched for an `OpenRGB` `AppImage`, relative to the home directory.
const APPIMAGE_DIRS: [&str; 3] = ["AppImages", "Applications", ".local/bin"];

/// `OpenRGB-x86_64.AppImage`, `openrgb-mk104.appimage`, …: starts with "openrgb", any case.
fn is_openrgb_appimage(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_lowercase();
    name.starts_with("openrgb") && name.ends_with(".appimage")
}

/// A change to a child's environment.
#[derive(Debug, PartialEq, Eq)]
enum EnvFix {
    Remove(String),
    Set(String, String),
}

/// Variables describing the `AppImage` itself: never meaningful to a child.
const APPIMAGE_SELF: [&str; 4] = ["APPDIR", "APPIMAGE", "ARGV0", "OWD"];
/// Variables an `AppImage`'s `AppRun` may point into `$APPDIR` (library, plugin and module
/// paths) that would break another program started from it.
const APPIMAGE_PATHS: [&str; 12] = [
    "LD_LIBRARY_PATH",
    "LD_PRELOAD",
    "PYTHONHOME",
    "PYTHONPATH",
    "PERLLIB",
    "PERL5LIB",
    "QT_PLUGIN_PATH",
    "QML2_IMPORT_PATH",
    "GSETTINGS_SCHEMA_DIR",
    "GI_TYPELIB_PATH",
    "PATH",
    "XDG_DATA_DIRS",
];
const APPIMAGE_PREFIXES: [&str; 4] = ["GTK_", "GIO_", "GST_", "GDK_PIXBUF_"];
/// Search paths that get duplicates once the `$APPDIR` entries in front are gone.
const DEDUP_LISTS: [&str; 2] = ["PATH", "XDG_DATA_DIRS"];
/// Where some `AppRun` scripts keep a variable's value from before the `AppImage` started.
const ORIGINAL_PREFIX: &str = "APPIMAGE_ORIGINAL_";

/// How to undo the `AppImage` environment for a child process: nothing unless this process
/// runs from an `AppImage` (`APPDIR` or `APPIMAGE` set).
///
/// A variable is put back to its saved original where the `AppRun` kept one. Otherwise only
/// what points into `$APPDIR` goes: path-list entries inside it are dropped (a user's own
/// `LD_LIBRARY_PATH` entries stay), and a variable left empty is removed. Values that are not
/// `$APPDIR` paths stay as they are; that includes `GTK_THEME`, which Tauri's GTK hook has
/// already replaced with Adwaita without saving the user's value, so a child started from the
/// `AppImage` gets Adwaita too.
fn appimage_env_fixes(vars: &[(String, String)]) -> Vec<EnvFix> {
    let get = |name: &str| {
        vars.iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    if get("APPDIR").is_none() && get("APPIMAGE").is_none() {
        return Vec::new();
    }
    let appdir = get("APPDIR").filter(|d| !d.is_empty());
    let original = |name: &str| get(&format!("{ORIGINAL_PREFIX}{name}")).map(str::to_owned);
    let mut fixes = Vec::new();
    for (name, value) in vars {
        if name.starts_with(ORIGINAL_PREFIX) {
            continue;
        }
        if APPIMAGE_SELF.contains(&name.as_str()) {
            fixes.push(EnvFix::Remove(name.clone()));
            continue;
        }
        let touched = APPIMAGE_PATHS.contains(&name.as_str())
            || APPIMAGE_PREFIXES.iter().any(|p| name.starts_with(p));
        if !touched {
            continue;
        }
        if let Some(v) = original(name) {
            fixes.push(EnvFix::Set(name.clone(), v));
            continue;
        }
        let Some(appdir) = appdir else { continue };
        let mut kept: Vec<&str> = Vec::new();
        for entry in value.split(':') {
            let duplicate = DEDUP_LISTS.contains(&name.as_str()) && kept.contains(&entry);
            if !entry.starts_with(appdir) && !duplicate {
                kept.push(entry);
            }
        }
        let joined = kept.join(":");
        if joined != *value {
            fixes.push(if kept.iter().all(|e| e.is_empty()) {
                EnvFix::Remove(name.clone())
            } else {
                EnvFix::Set(name.clone(), joined)
            });
        }
    }
    fixes
}

/// Whether `header` (a file's first bytes) starts a native program for the platform: ELF on
/// Unix (`AppImage`s are ELF), PE (`MZ`) on Windows. Scripts and other files are not.
fn is_program_header(header: &[u8], windows: bool) -> bool {
    if windows {
        header.starts_with(b"MZ")
    } else {
        header.starts_with(b"\x7fELF")
    }
}

/// Whether `path` is a native program for this platform, not a launcher script or other file.
fn is_program(path: &Path) -> bool {
    use std::io::Read;
    let mut header = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_ok_and(|()| is_program_header(&header, cfg!(windows)))
}

/// The systemd user unit `start` prefers when it exists.
const SYSTEMD_UNIT: &str = "openrgb.service";

/// What `systemctl --user show -p LoadState,ActiveState,SubState,NRestarts` says about a unit.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct UnitState {
    load: String,
    active: String,
    sub: String,
    restarts: u32,
}

impl UnitState {
    /// Parses `Key=value` lines; unknown keys are ignored, missing ones stay empty.
    fn parse(show: &str) -> Self {
        let mut state = Self::default();
        for (key, value) in show.lines().filter_map(|l| l.split_once('=')) {
            let value = value.trim();
            match key.trim() {
                "LoadState" => value.clone_into(&mut state.load),
                "ActiveState" => value.clone_into(&mut state.active),
                "SubState" => value.clone_into(&mut state.sub),
                "NRestarts" => state.restarts = value.parse().unwrap_or(0),
                _ => {}
            }
        }
        state
    }

    /// The unit exists and may be started: loaded, not masked or missing.
    fn usable(&self) -> bool {
        self.load == "loaded"
    }

    /// Why the unit is not coming up, judged against its restart count when Start began; `None`
    /// while it runs or is (re)starting for the first time.
    fn down(&self, restarts_at_start: u32) -> Option<String> {
        let journal = "see `journalctl --user -u openrgb` for why";
        match self.active.as_str() {
            "failed" => Some(format!("{SYSTEMD_UNIT} failed; {journal}.")),
            "inactive" => Some(format!("{SYSTEMD_UNIT} stopped; {journal}.")),
            // With Restart=on-failure a crashing unit cycles through "activating": restarts
            // since Start began mean it keeps dying.
            _ if self.restarts > restarts_at_start => {
                let n = self.restarts - restarts_at_start;
                let restarts = if n == 1 { "restart" } else { "restarts" };
                Some(format!(
                    "{SYSTEMD_UNIT} keeps crashing ({n} {restarts}); {journal}."
                ))
            }
            _ => None,
        }
    }
}

/// The current state of the user's `openrgb.service`; `None` without systemd.
fn unit_state() -> Option<UnitState> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let out = Command::new("systemctl")
        .args([
            "--user",
            "show",
            "-p",
            "LoadState,ActiveState,SubState,NRestarts",
            SYSTEMD_UNIT,
        ])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| UnitState::parse(&String::from_utf8_lossy(&out.stdout)))
}

/// Whether the user's systemd instance has a usable `openrgb.service` (a masked or missing
/// unit counts as absent, so Start falls back to the program).
fn systemd_unit() -> bool {
    unit_state().is_some_and(|u| u.usable())
}

/// The `OpenRGB` `AppImage` to start from `dirs`: executable `AppImage`s only (no scripts).
///
/// The rule: the most recently modified one across all the folders (a fresh download or
/// build wins over an old copy); equal times go to the first by path.
fn appimage_in(dirs: &[PathBuf]) -> Option<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| is_openrgb_appimage(&e.file_name()))
        .map(|e| e.path())
        .filter(|p| is_executable(p) && is_program(p))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    // Newest first; among equal times, the first path.
    found.sort_by(|(ta, pa), (tb, pb)| tb.cmp(ta).then_with(|| pa.cmp(pb)));
    found.into_iter().next().map(|(_, p)| p)
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// An `OpenRGB` `AppImage` in the usual folders under `$HOME`.
fn appimage() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let dirs: Vec<PathBuf> = APPIMAGE_DIRS.iter().map(|d| home.join(d)).collect();
    appimage_in(&dirs)
}

/// Whether an SDK server answers at `addr`.
fn answers(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

/// How to start `OpenRGB` directly: an installed package first (when its program is a native
/// program, not a wrapper script), else a found `AppImage`.
fn launch_command() -> Option<Command> {
    OPENRGB
        .launch_command()
        .filter(|cmd| is_program(Path::new(cmd.get_program())))
        .or_else(|| appimage().map(Command::new))
}

/// Whether `OpenRGB` can be started: the same check `start` uses, so the banner never offers
/// "Start" for something `start` would then not find.
fn startable() -> bool {
    systemd_unit() || launch_command().is_some()
}

/// Blocking (runs `flatpak info`, `PATH` lookups and a short connection attempt).
///
/// `connected`: the lighting worker already talks to a server.
pub fn view(addr: Option<SocketAddr>, connected: bool) -> SetupView {
    let running = connected || addr.is_some_and(answers);
    SetupView {
        running,
        installed: running || startable(),
        plans: plans()
            .iter()
            .map(|p| PlanView {
                manager: p.manager().to_string(),
                command: p.display(),
                needs_reboot: p.needs_reboot(),
            })
            .collect(),
        url: OPENRGB.url,
    }
}

/// A finished install: what to tell the user, and whether it needs a reboot first.
pub struct Installed {
    pub message: String,
    pub needs_reboot: bool,
}

/// Runs install option `index` of [`view`]'s list. Blocking, possibly for minutes.
pub fn install(index: usize) -> Result<Installed, String> {
    let plans = plans();
    let plan = plans
        .get(index)
        .ok_or("that install option is gone; reopen the list")?;
    tracing::info!(manager = %plan.manager(), command = %plan.display(), "installing OpenRGB");
    match plan.run(Elevation::Gui) {
        Ok(_) => {}
        // Some managers fail when it is already there; trust the probe over the exit code.
        Err(e) if startable() => {
            tracing::warn!("installer reported {e}, but OpenRGB is present");
        }
        Err(e) => return Err(e.to_string()),
    }
    if plan.needs_reboot() {
        return Ok(Installed {
            message: "Installed. Reboot, then press Reload.".to_owned(),
            needs_reboot: true,
        });
    }
    if !startable() {
        return Err("the installer finished, but OpenRGB was not found afterwards".to_owned());
    }
    Ok(Installed {
        message: OPENRGB.post_install.unwrap_or("Installed.").to_owned(),
        needs_reboot: false,
    })
}

/// Starts `OpenRGB` with its SDK server and waits (up to 20 s) until `addr` answers.
pub fn start(addr: SocketAddr) -> Result<(), String> {
    if answers(addr) {
        return Ok(());
    }
    if systemd_unit() {
        // The user's own unit knows how OpenRGB should run (its arguments, environment).
        tracing::info!(unit = SYSTEMD_UNIT, "starting OpenRGB through systemd");
        let restarts_at_start = unit_state().map_or(0, |u| u.restarts);
        let status = Command::new("systemctl")
            .args(["--user", "start", SYSTEMD_UNIT])
            .status()
            .map_err(|e| format!("could not run systemctl: {e}"))?;
        if !status.success() {
            return Err(format!(
                "systemctl --user start {SYSTEMD_UNIT} failed ({status})"
            ));
        }
        return wait_for(addr, || unit_state()?.down(restarts_at_start));
    }
    // A fixed program and one fixed argument: nothing passes through a shell.
    let mut cmd = launch_command().ok_or("OpenRGB was not found")?;
    cmd.arg("--server");
    // From our own AppImage, OpenRGB must not inherit its library and plugin paths.
    let vars: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    for fix in appimage_env_fixes(&vars) {
        match fix {
            EnvFix::Remove(name) => cmd.env_remove(name),
            EnvFix::Set(name, value) => cmd.env(name, value),
        };
    }
    tracing::info!(program = ?cmd.get_program(), "starting OpenRGB");
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start OpenRGB: {e}"))?;
    wait_for(addr, move || {
        let exited = child.try_wait().ok().flatten()?;
        Some(format!("OpenRGB exited right away ({exited})."))
    })
}

/// Waits (up to 20 s) until the SDK server at `addr` answers; stops early when `gone` reports
/// that `OpenRGB` is no longer running.
fn wait_for(addr: SocketAddr, mut gone: impl FnMut() -> Option<String>) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if answers(addr) {
            return Ok(());
        }
        if let Some(why) = gone() {
            return Err(why);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(
        "OpenRGB started, but its SDK server did not answer. Enable \"Start Server\" in OpenRGB."
            .to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appimage_names() {
        for name in [
            "openrgb-mk104.appimage",
            "OpenRGB-x86_64.AppImage",
            "openrgb.appimage_0.appimage",
            "OpenRGB_0.9_x86_64_b5f46e3.AppImage",
        ] {
            assert!(is_openrgb_appimage(OsStr::new(name)), "{name}");
        }
        for name in [
            "OpenRGB",
            "openrgb.zip",
            "Other.AppImage",
            "OpenRGB.AppImage.part",
            "not-openrgb.AppImage",
        ] {
            assert!(!is_openrgb_appimage(OsStr::new(name)), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn finds_only_executable_appimages_in_order() -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("it-appimage-{}", std::process::id()));
        let (empty, apps) = (root.join("AppImages"), root.join("Applications"));
        for dir in [&empty, &apps] {
            std::fs::create_dir_all(dir)?;
        }
        let write = |path: &Path, body: &[u8], mode: u32| -> std::io::Result<()> {
            std::fs::write(path, body)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        };
        let elf = b"\x7fELF\x02\x01\x01\0AI\x02";
        write(&empty.join("OpenRGB.AppImage"), elf, 0o644)?; // not executable: ignored
        write(
            &empty.join("openrgb-0.AppImage"),
            b"#!/bin/sh\nexec x\n",
            0o755,
        )?; // a script
        write(&apps.join("openrgb-b.AppImage"), elf, 0o755)?;
        write(&apps.join("openrgb-a.AppImage"), elf, 0o755)?;
        let dirs = [empty.clone(), apps.clone(), root.join("missing")];
        // One fixed time for both, so they really tie.
        let old = std::time::SystemTime::now() - Duration::from_secs(100);
        let set_time = |path: &Path| -> std::io::Result<()> {
            std::fs::File::options()
                .write(true)
                .open(path)?
                .set_modified(old)
        };
        // Same age: the first by path.
        for name in ["openrgb-a.AppImage", "openrgb-b.AppImage"] {
            set_time(&apps.join(name))?;
        }
        let tie = appimage_in(&dirs);
        // A newer copy wins, wherever it is (`openrgb-mk104` beats an old `openrgb`).
        write(&empty.join("openrgb-new.AppImage"), elf, 0o755)?;
        let newest = appimage_in(&dirs);
        std::fs::remove_dir_all(&root)?;
        assert_eq!(tie, Some(apps.join("openrgb-a.AppImage")));
        assert_eq!(newest, Some(empty.join("openrgb-new.AppImage")));
        Ok(())
    }

    fn vars(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn env_untouched_outside_an_appimage() {
        let env = vars(&[("LD_LIBRARY_PATH", "/opt/x"), ("GTK_THEME", "Breeze")]);
        assert_eq!(appimage_env_fixes(&env), Vec::new());
    }

    #[test]
    fn appimage_env_is_undone_for_the_child() {
        let env = vars(&[
            ("APPDIR", "/tmp/.mount_inputX"),
            ("APPIMAGE", "/home/u/AppImages/input-tester.appimage"),
            ("GTK_PATH", "/tmp/.mount_inputX//usr/lib/gtk-3.0"),
            ("GTK_THEME", "Adwaita:light"),
            ("GTK_IM_MODULE", "ibus"),
            (
                "GDK_PIXBUF_MODULE_FILE",
                "/tmp/.mount_inputX//usr/lib/loaders.cache",
            ),
            ("GIO_MODULE_DIR", "/tmp/.mount_inputX//usr/lib/gio/modules"),
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_inputX/usr/lib:/opt/cuda/lib64",
            ),
            ("PYTHONPATH", "/tmp/.mount_inputX/usr/lib/python3"),
            ("APPIMAGE_ORIGINAL_QT_PLUGIN_PATH", "/opt/qt/plugins"),
            ("QT_PLUGIN_PATH", "/tmp/.mount_inputX/usr/plugins"),
            (
                "XDG_DATA_DIRS",
                "/tmp/.mount_inputX/usr/share:/usr/share:/usr/local/share:/usr/share",
            ),
            ("PATH", "/usr/bin:/bin"),
            ("HOME", "/home/u"),
        ]);
        let expect = [
            EnvFix::Remove("APPDIR".into()),
            EnvFix::Remove("APPIMAGE".into()),
            EnvFix::Remove("GTK_PATH".into()),
            EnvFix::Remove("GDK_PIXBUF_MODULE_FILE".into()),
            EnvFix::Remove("GIO_MODULE_DIR".into()),
            EnvFix::Set("LD_LIBRARY_PATH".into(), "/opt/cuda/lib64".into()),
            EnvFix::Remove("PYTHONPATH".into()),
            EnvFix::Set("QT_PLUGIN_PATH".into(), "/opt/qt/plugins".into()),
            EnvFix::Set("XDG_DATA_DIRS".into(), "/usr/share:/usr/local/share".into()),
        ];
        assert_eq!(
            appimage_env_fixes(&env),
            expect,
            "user-facing GTK values, PATH and HOME are left alone"
        );
    }

    #[test]
    fn program_headers_per_platform() {
        let elf = b"\x7fELF\x02\x01\x01\0";
        let pe = b"MZ\x90\0\x03\0";
        assert!(is_program_header(elf, false));
        assert!(!is_program_header(pe, false), "an .exe is no Linux program");
        assert!(is_program_header(pe, true), "OpenRGB.exe");
        assert!(!is_program_header(elf, true));
        for windows in [false, true] {
            assert!(!is_program_header(b"#!/bin/sh\n", windows), "scripts never");
            assert!(!is_program_header(b"@echo off", windows));
            assert!(!is_program_header(b"", windows));
        }
    }

    #[test]
    fn programs_on_disk() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("it-prog-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let (native, script) = (dir.join("native"), dir.join("script"));
        let header: &[u8] = if cfg!(windows) {
            b"MZ\x90\0"
        } else {
            b"\x7fELF\x02\x01"
        };
        std::fs::write(&native, header)?;
        std::fs::write(&script, b"#!/bin/sh\n")?;
        let result = (
            is_program(&native),
            is_program(&script),
            is_program(&dir.join("missing")),
        );
        std::fs::remove_dir_all(&dir)?;
        assert_eq!(result, (true, false, false));
        Ok(())
    }

    fn unit(show: &str) -> UnitState {
        UnitState::parse(show)
    }

    #[test]
    fn unit_show_output_is_parsed() {
        let u =
            unit("LoadState=loaded\nActiveState=activating\nSubState=auto-restart\nNRestarts=3\n");
        assert_eq!(
            u,
            UnitState {
                load: "loaded".into(),
                active: "activating".into(),
                sub: "auto-restart".into(),
                restarts: 3,
            }
        );
        assert_eq!(unit("garbage\nNRestarts=x"), UnitState::default());
    }

    #[test]
    fn masked_or_missing_units_are_absent() {
        assert!(unit("LoadState=loaded").usable());
        assert!(
            !unit("LoadState=masked").usable(),
            "fall back to the program"
        );
        assert!(!unit("LoadState=not-found").usable());
        assert!(!unit("").usable());
    }

    #[test]
    fn unit_down_states() {
        let down = |show: &str, at_start: u32| unit(show).down(at_start);
        assert!(down("ActiveState=failed", 0).is_some_and(|m| m.contains("failed")));
        assert!(down("ActiveState=inactive", 0).is_some_and(|m| m.contains("stopped")));
        assert_eq!(down("ActiveState=active\nNRestarts=0", 0), None);
        assert_eq!(
            down("ActiveState=activating\nNRestarts=2", 2),
            None,
            "first start"
        );
        assert!(
            down(
                "ActiveState=activating\nSubState=auto-restart\nNRestarts=4",
                2
            )
            .is_some_and(|m| m.contains("keeps crashing (2 restarts)")),
            "Restart=on-failure looping"
        );
        assert!(
            down("ActiveState=activating\nNRestarts=3", 2)
                .is_some_and(|m| m.contains("keeps crashing (1 restart)")),
            "Restart=on-failure looping"
        );
    }

    #[test]
    fn a_search_path_of_only_appimage_entries_is_removed() {
        let env = vars(&[("APPDIR", "/a"), ("XDG_DATA_DIRS", "/a/usr/share")]);
        assert_eq!(
            appimage_env_fixes(&env),
            [
                EnvFix::Remove("APPDIR".into()),
                EnvFix::Remove("XDG_DATA_DIRS".into())
            ]
        );
    }
}
