//! Detect a missing external program and offer ways to install it.
//!
//! The flow an app follows:
//! 1. [`Dependency::is_installed`]: done if it is.
//! 2. [`Dependency::plan`] against [`Host::detect`]: one [`InstallPlan`] per package manager
//!    present on this machine that knows the package, best first. Pure; nothing runs.
//! 3. Show the user the plans ([`InstallPlan::display`]), the fallback URL and Cancel.
//! 4. [`InstallPlan::run`] the chosen one (blocking; output captured), then check again.
//!
//! Package names differ per manager, so the caller lists them in [`Dependency::packages`].

mod manager;
mod run;

use std::path::{Path, PathBuf};

pub use manager::{Manager, Os};
pub use run::{Elevation, Error};

/// How to tell whether a dependency is already present. Any matching probe counts.
#[derive(Debug, Clone, Copy)]
pub enum Probe {
    /// An executable name looked up on `PATH`.
    Binary(&'static str),
    /// An absolute path; `%VAR%`-free, so callers expand environment variables themselves
    /// (see [`Probe::Env`]).
    Path(&'static str),
    /// A path relative to the directory in an environment variable, e.g.
    /// `("ProgramFiles", "OpenRGB/OpenRGB.exe")`.
    Env(&'static str, &'static str),
    /// Anything else (a running service, a port that answers, a registry key …).
    Custom(fn() -> bool),
}

impl Probe {
    #[must_use]
    pub fn matches(&self) -> bool {
        match *self {
            Self::Binary(name) => which::which(name).is_ok(),
            Self::Path(path) => Path::new(path).exists(),
            Self::Env(var, rel) => {
                std::env::var_os(var).is_some_and(|dir| PathBuf::from(dir).join(rel).exists())
            }
            Self::Custom(check) => check(),
        }
    }
}

/// An external program the app wants.
#[derive(Debug, Clone, Copy)]
pub struct Dependency {
    /// Human name, e.g. `"OpenRGB"`.
    pub name: &'static str,
    pub probes: &'static [Probe],
    /// Package id per manager. Managers missing here are never offered.
    pub packages: &'static [(Manager, &'static str)],
    /// Download page offered as the manual option.
    pub url: Option<&'static str>,
    /// Shown after a successful install, e.g. a reminder to enable a server option.
    pub post_install: Option<&'static str>,
}

impl Dependency {
    #[must_use]
    pub fn is_installed(&self) -> bool {
        self.probes.iter().any(Probe::matches)
    }

    /// Install options on `host`, best first.
    #[must_use]
    pub fn plan(&self, host: &Host) -> Vec<InstallPlan> {
        let mut plans: Vec<InstallPlan> = host
            .managers()
            .into_iter()
            .filter_map(|m| {
                let (_, package) = self.packages.iter().find(|(pm, _)| *pm == m)?;
                Some(InstallPlan {
                    manager: m,
                    argv: m.install_argv(package),
                    needs_elevation: m.needs_elevation(),
                    needs_reboot: m.needs_reboot(),
                })
            })
            .collect();
        plans.sort_by_key(|p| p.manager.rank(host.immutable));
        plans
    }
}

/// What this machine offers. [`Host::detect`] in apps, [`Host::new`] in tests.
#[derive(Debug, Clone)]
pub struct Host {
    pub os: Os,
    /// Image-based Linux (Fedora Atomic, Bazzite, Silverblue …): `/run/ostree-booted` exists.
    pub immutable: bool,
    /// Managers whose binary was found.
    pub present: Vec<Manager>,
}

impl Host {
    #[must_use]
    pub fn new(os: Os, immutable: bool, present: Vec<Manager>) -> Self {
        Self {
            os,
            immutable,
            present,
        }
    }

    #[must_use]
    pub fn detect() -> Self {
        let os = Os::current();
        let present = Manager::ALL
            .into_iter()
            .filter(|m| m.supports(os) && which::which(m.binary()).is_ok())
            .collect();
        Self::new(os, Path::new("/run/ostree-booted").exists(), present)
    }

    /// Usable managers. On an immutable host the base-image managers (dnf, apt …) are
    /// present but cannot install, so they are dropped.
    #[must_use]
    pub fn managers(&self) -> Vec<Manager> {
        self.present
            .iter()
            .copied()
            .filter(|m| m.supports(self.os))
            .filter(|m| !(self.immutable && m.needs_elevation()))
            .filter(|m| self.immutable || *m != Manager::RpmOstree)
            .collect()
    }
}

/// One way to install a dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    pub manager: Manager,
    /// Command line, program first, without any elevation wrapper.
    pub argv: Vec<String>,
    pub needs_elevation: bool,
    pub needs_reboot: bool,
}

impl InstallPlan {
    /// The command as the user would type it, for showing before running.
    #[must_use]
    pub fn display(&self) -> String {
        let cmd = self.argv.join(" ");
        if self.needs_elevation && cfg!(unix) {
            format!("sudo {cmd}")
        } else {
            cmd
        }
    }
}

#[cfg(test)]
mod tests;
