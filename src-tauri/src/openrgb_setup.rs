//! Finding, installing and starting `OpenRGB` when the app cannot connect to it.
//!
//! Found, in this order: an SDK server that answers (or a device the lighting worker already
//! talks to), a Flatpak, a binary on `PATH` (or the Windows install paths), then an `AppImage`
//! in the usual folders (`~/AppImages`, `~/Applications`, `~/.local/bin`).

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

/// Variables an `AppImage`'s `AppRun` sets for the app (library and plugin paths, GTK and
/// `GStreamer` module locations) that would break another program started from it.
const APPIMAGE_VARS: [&str; 14] = [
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
    "APPDIR",
    "APPIMAGE",
    "ARGV0",
    "OWD",
];
const APPIMAGE_PREFIXES: [&str; 4] = ["GTK_", "GIO_", "GST_", "GDK_PIXBUF_"];
/// Search paths the `AppRun` prepends `$APPDIR` entries to.
const APPIMAGE_LISTS: [&str; 2] = ["PATH", "XDG_DATA_DIRS"];
/// Where some `AppRun` scripts keep a variable's value from before the `AppImage` started.
const ORIGINAL_PREFIX: &str = "APPIMAGE_ORIGINAL_";

/// How to undo the `AppImage` environment for a child process: nothing unless this process
/// runs from an `AppImage` (`APPDIR` or `APPIMAGE` set). Variables are put back to their saved
/// original where the `AppRun` kept one, else removed; search paths lose their `$APPDIR` entries.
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
        let set_by_apprun = APPIMAGE_VARS.contains(&name.as_str())
            || APPIMAGE_PREFIXES.iter().any(|p| name.starts_with(p));
        if set_by_apprun {
            fixes.push(original(name).map_or_else(
                || EnvFix::Remove(name.clone()),
                |v| EnvFix::Set(name.clone(), v),
            ));
        } else if APPIMAGE_LISTS.contains(&name.as_str()) {
            if let Some(v) = original(name) {
                fixes.push(EnvFix::Set(name.clone(), v));
                continue;
            }
            let Some(appdir) = appdir else { continue };
            let kept: Vec<&str> = value
                .split(':')
                .filter(|entry| !entry.starts_with(appdir))
                .collect();
            if kept.len() != value.split(':').count() {
                fixes.push(if kept.is_empty() {
                    EnvFix::Remove(name.clone())
                } else {
                    EnvFix::Set(name.clone(), kept.join(":"))
                });
            }
        }
    }
    fixes
}

/// The first executable `OpenRGB` `AppImage` in `dirs`, by file name order.
fn appimage_in(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().find_map(|dir| {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .ok()?
            .filter_map(Result::ok)
            .filter(|e| is_openrgb_appimage(&e.file_name()))
            .map(|e| e.path())
            .filter(|p| is_executable(p))
            .collect();
        found.sort();
        found.into_iter().next()
    })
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

/// How to start `OpenRGB`: an installed package first, else a found `AppImage`.
fn launch_command() -> Option<Command> {
    OPENRGB
        .launch_command()
        .or_else(|| appimage().map(Command::new))
}

/// Blocking (runs `flatpak info`, `PATH` lookups and a short connection attempt).
///
/// `connected`: the lighting worker already talks to a server.
pub fn view(addr: Option<SocketAddr>, connected: bool) -> SetupView {
    let running = connected || addr.is_some_and(answers);
    SetupView {
        running,
        installed: running || OPENRGB.is_installed() || appimage().is_some(),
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
        Err(e) if OPENRGB.is_installed() => {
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
    if !OPENRGB.is_installed() {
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
    cmd.spawn()
        .map_err(|e| format!("could not start OpenRGB: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if answers(addr) {
            return Ok(());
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
        let write = |path: &Path, mode: u32| -> std::io::Result<()> {
            std::fs::write(path, b"")?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        };
        write(&empty.join("OpenRGB.AppImage"), 0o644)?; // not executable: ignored
        write(&apps.join("openrgb-b.AppImage"), 0o755)?;
        write(&apps.join("openrgb-a.AppImage"), 0o755)?;
        let found = appimage_in(&[empty, apps.clone(), root.join("missing")]);
        std::fs::remove_dir_all(&root)?;
        assert_eq!(found, Some(apps.join("openrgb-a.AppImage")));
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
            (
                "GDK_PIXBUF_MODULE_FILE",
                "/tmp/.mount_inputX//usr/lib/loaders.cache",
            ),
            ("GIO_MODULE_DIR", "/tmp/.mount_inputX//usr/lib/gio/modules"),
            ("LD_LIBRARY_PATH", "/tmp/.mount_inputX/usr/lib"),
            ("APPIMAGE_ORIGINAL_LD_LIBRARY_PATH", "/opt/mine"),
            (
                "XDG_DATA_DIRS",
                "/tmp/.mount_inputX/usr/share:/usr/share:/usr/local/share",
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
            EnvFix::Set("LD_LIBRARY_PATH".into(), "/opt/mine".into()),
            EnvFix::Set("XDG_DATA_DIRS".into(), "/usr/share:/usr/local/share".into()),
        ];
        assert_eq!(
            appimage_env_fixes(&env),
            expect,
            "PATH and HOME are left alone"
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
