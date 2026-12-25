//! Finding, installing and starting `OpenRGB` when the app cannot connect to it.

use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use dep_install::{Dependency, Elevation, Host, InstallPlan, Manager, Probe};
use serde::Serialize;

pub const OPENRGB: Dependency = Dependency {
    name: "OpenRGB",
    probes: &[
        Probe::Env("ProgramFiles", "OpenRGB/OpenRGB.exe"),
        Probe::Env("LOCALAPPDATA", "Microsoft/WinGet/Links/OpenRGB.exe"),
        Probe::Env("LOCALAPPDATA", "Programs/OpenRGB/OpenRGB.exe"),
        Probe::Binary("openrgb"),
        Probe::Binary("OpenRGB"),
        Probe::Flatpak("org.openrgb.OpenRGB"),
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

/// Blocking (runs `flatpak info` and `PATH` lookups).
pub fn view() -> SetupView {
    SetupView {
        installed: OPENRGB.is_installed(),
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
    let mut cmd = OPENRGB.launch_command().ok_or("OpenRGB was not found")?;
    cmd.arg("--server");
    cmd.spawn()
        .map_err(|e| format!("could not start OpenRGB: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(
        "OpenRGB started, but its SDK server did not answer. Enable \"Start Server\" in OpenRGB."
            .to_owned(),
    )
}
