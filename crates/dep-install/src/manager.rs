//! Package managers: what they are called, where they exist and how they install.

use std::fmt;

/// A package manager this crate can drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Manager {
    Winget,
    Scoop,
    Choco,
    Brew,
    Flatpak,
    Apt,
    Dnf,
    Pacman,
    Zypper,
    RpmOstree,
    Nix,
}

/// Operating system family, as far as package managers care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    MacOs,
    Linux,
    Other,
}

impl Os {
    #[must_use]
    pub fn current() -> Self {
        match std::env::consts::OS {
            "windows" => Self::Windows,
            "macos" => Self::MacOs,
            "linux" => Self::Linux,
            _ => Self::Other,
        }
    }
}

impl Manager {
    /// Every manager, in no particular order.
    pub const ALL: [Self; 11] = [
        Self::Winget,
        Self::Scoop,
        Self::Choco,
        Self::Brew,
        Self::Flatpak,
        Self::Apt,
        Self::Dnf,
        Self::Pacman,
        Self::Zypper,
        Self::RpmOstree,
        Self::Nix,
    ];

    /// The executable that must be on `PATH` for this manager to be usable.
    #[must_use]
    pub const fn binary(self) -> &'static str {
        match self {
            Self::Winget => "winget",
            Self::Scoop => "scoop",
            Self::Choco => "choco",
            Self::Brew => "brew",
            Self::Flatpak => "flatpak",
            Self::Apt => "apt-get",
            Self::Dnf => "dnf",
            Self::Pacman => "pacman",
            Self::Zypper => "zypper",
            Self::RpmOstree => "rpm-ostree",
            Self::Nix => "nix",
        }
    }

    /// Whether this manager is meaningful on `os` at all.
    #[must_use]
    pub const fn supports(self, os: Os) -> bool {
        match self {
            Self::Winget | Self::Scoop | Self::Choco => matches!(os, Os::Windows),
            Self::Brew | Self::Nix => matches!(os, Os::MacOs | Os::Linux),
            Self::Flatpak
            | Self::Apt
            | Self::Dnf
            | Self::Pacman
            | Self::Zypper
            | Self::RpmOstree => {
                matches!(os, Os::Linux)
            }
        }
    }

    /// Whether the install command must be run as administrator / root by us.
    /// Managers that ask for permission themselves (winget's UAC prompt, flatpak and
    /// rpm-ostree through polkit) return `false`.
    #[must_use]
    pub const fn needs_elevation(self) -> bool {
        matches!(
            self,
            Self::Choco | Self::Apt | Self::Dnf | Self::Pacman | Self::Zypper
        )
    }

    /// Whether the package is only usable after a reboot (layered ostree packages).
    #[must_use]
    pub const fn needs_reboot(self) -> bool {
        matches!(self, Self::RpmOstree)
    }

    /// Non-interactive install command line for `package` (program first).
    #[must_use]
    pub fn install_argv(self, package: &str) -> Vec<String> {
        let parts: &[&str] = match self {
            Self::Winget => &[
                "winget",
                "install",
                "-e",
                "--id",
                package,
                "--accept-package-agreements",
                "--accept-source-agreements",
            ],
            Self::Scoop => &["scoop", "install", package],
            Self::Choco => &["choco", "install", "-y", package],
            Self::Brew => &["brew", "install", package],
            Self::Flatpak => &[
                "flatpak",
                "install",
                "-y",
                "--noninteractive",
                "flathub",
                package,
            ],
            Self::Apt => &["apt-get", "install", "-y", package],
            Self::Dnf => &["dnf", "install", "-y", package],
            Self::Pacman => &["pacman", "-S", "--needed", "--noconfirm", package],
            Self::Zypper => &["zypper", "--non-interactive", "install", package],
            Self::RpmOstree => &["rpm-ostree", "install", "--idempotent", package],
            Self::Nix => {
                return vec![
                    "nix".into(),
                    "profile".into(),
                    "install".into(),
                    format!("nixpkgs#{package}"),
                ];
            }
        };
        parts.iter().map(|&s| s.to_owned()).collect()
    }

    /// Preference rank (lower is offered first). On image-based (ostree) systems flatpak
    /// leads and the mutable distro manager is dropped elsewhere.
    #[must_use]
    pub const fn rank(self, immutable: bool) -> u8 {
        match self {
            Self::Flatpak if immutable => 0,
            Self::Winget => 0,
            Self::Scoop | Self::Apt | Self::Dnf | Self::Pacman | Self::Zypper => 1,
            Self::Choco | Self::Flatpak => 2,
            Self::Brew => 3,
            Self::Nix => 4,
            Self::RpmOstree => 5,
        }
    }
}

impl fmt::Display for Manager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Winget => "winget",
            Self::Scoop => "Scoop",
            Self::Choco => "Chocolatey",
            Self::Brew => "Homebrew",
            Self::Flatpak => "Flatpak",
            Self::Apt => "APT",
            Self::Dnf => "DNF",
            Self::Pacman => "pacman",
            Self::Zypper => "zypper",
            Self::RpmOstree => "rpm-ostree",
            Self::Nix => "Nix",
        })
    }
}
