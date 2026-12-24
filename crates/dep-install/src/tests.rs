use super::*;

const OPENRGB: Dependency = Dependency {
    name: "OpenRGB",
    probes: &[Probe::Custom(|| false)],
    packages: &[
        (Manager::Winget, "CalcProgrammer1.OpenRGB"),
        (Manager::Flatpak, "org.openrgb.OpenRGB"),
        (Manager::Apt, "openrgb"),
        (Manager::Dnf, "openrgb"),
        (Manager::RpmOstree, "openrgb"),
    ],
    url: Some("https://openrgb.org/releases.html"),
    post_install: None,
};

fn managers(plans: &[InstallPlan]) -> Vec<Manager> {
    plans.iter().map(|p| p.manager).collect()
}

#[test]
fn windows_offers_only_windows_managers_it_has_packages_for() {
    let host = Host::new(
        Os::Windows,
        false,
        vec![Manager::Scoop, Manager::Winget, Manager::Apt],
    );
    let plans = OPENRGB.plan(&host);
    assert_eq!(managers(&plans), [Manager::Winget]);
    assert!(!plans[0].needs_elevation);
    assert_eq!(
        plans[0].argv[..5],
        ["winget", "install", "-e", "--id", "CalcProgrammer1.OpenRGB"]
    );
}

#[test]
fn mutable_linux_prefers_distro_manager_and_hides_rpm_ostree() {
    let host = Host::new(
        Os::Linux,
        false,
        vec![Manager::Flatpak, Manager::Dnf, Manager::RpmOstree],
    );
    let plans = OPENRGB.plan(&host);
    assert_eq!(managers(&plans), [Manager::Dnf, Manager::Flatpak]);
    assert!(plans[0].needs_elevation);
    assert_eq!(
        plans[0].display(),
        if cfg!(unix) {
            "sudo dnf install -y openrgb"
        } else {
            "dnf install -y openrgb"
        }
    );
}

#[test]
fn immutable_linux_prefers_flatpak_and_drops_dnf() {
    let host = Host::new(
        Os::Linux,
        true,
        vec![Manager::Dnf, Manager::RpmOstree, Manager::Flatpak],
    );
    let plans = OPENRGB.plan(&host);
    assert_eq!(managers(&plans), [Manager::Flatpak, Manager::RpmOstree]);
    assert!(plans[1].needs_reboot);
}

#[test]
fn nothing_offered_without_matching_manager() {
    let host = Host::new(Os::MacOs, false, vec![Manager::Brew]);
    assert_eq!(OPENRGB.plan(&host), []);
}

#[test]
fn nix_uses_flake_reference() {
    assert_eq!(
        Manager::Nix.install_argv("openrgb"),
        ["nix", "profile", "install", "nixpkgs#openrgb"]
    );
}

#[test]
fn probes() {
    assert!(!OPENRGB.is_installed());
    assert!(Probe::Custom(|| true).matches());
    assert!(!Probe::Binary("definitely-not-a-real-binary-xyz").matches());
    assert!(!Probe::Env("DEP_INSTALL_UNSET_VAR", "x").matches());
}

#[test]
fn every_manager_has_consistent_metadata() {
    for m in Manager::ALL {
        let argv = m.install_argv("pkg");
        assert_eq!(argv[0], m.binary(), "{m}");
        assert!(argv.iter().any(|a| a.contains("pkg")), "{m}");
    }
}
