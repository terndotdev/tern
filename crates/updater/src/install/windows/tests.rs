use std::io::Write as _;

use super::*;

fn release() -> Release {
    Release {
        asset: Asset::Windows,
        version: Version::parse("1.20261226.0").unwrap(),
        sha256: "a".repeat(64),
        size: 12,
    }
}

#[test]
fn only_the_per_user_location_is_a_candidate() {
    let root = tempfile::tempdir().unwrap();
    let local = root.path();
    let installed = local.join("Programs").join("tern");
    // PowerShell compares the spelling passed over the environment to the
    // shell folder, including its native directory separators.
    let folder = installed_folder(local, &installed.join("tern.exe")).unwrap();
    assert_eq!(folder.as_os_str(), installed.as_os_str());
    for zip in [
        "Downloads/tern.exe",
        "tern.exe",
        "Programs/tern/tern-server.exe",
    ] {
        assert_eq!(installed_folder(local, &local.join(zip)), None);
    }
}

#[test]
fn the_offer_must_be_newer_and_for_this_installer() {
    let root = tempfile::tempdir().unwrap();
    let cache = root.path();
    let mut offer = release();
    let archive = cache.join("tern-1.20261226.0.exe");
    let earlier = Version::parse("1.20261219.1").unwrap();
    let later = Version::parse("1.20261226.1").unwrap();
    assert_eq!(validate(&archive, cache, &offer, earlier), Ok(()));
    for current in [offer.version, later] {
        assert_eq!(
            validate(&archive, cache, &offer, current),
            Err(InstallError::Unavailable)
        );
    }
    for wrong in [
        "tern-1.20261226.0.zip",
        "tern-1.20261219.1.exe",
        "other/tern-1.20261226.0.exe",
    ] {
        assert_eq!(
            validate(&cache.join(wrong), cache, &offer, earlier),
            Err(InstallError::Changed)
        );
    }
    offer.asset = Asset::Deb;
    assert_eq!(
        validate(&archive, cache, &offer, earlier),
        Err(InstallError::Unavailable)
    );
}

#[test]
fn the_new_process_confirms_its_own_version_once() {
    let root = tempfile::tempdir().unwrap();
    let cache = root.path();
    let running = release().version;
    for (text, expected) in [
        ("installed 1.20261226.0", Ok(running)),
        ("installed 1.20261219.1", Err(InstallError::Unconfirmed)),
        (
            "installed 1.20261226.0-beta",
            Err(InstallError::Unconfirmed),
        ),
        ("", Err(InstallError::Unconfirmed)),
        ("unknown", Err(InstallError::Unconfirmed)),
        ("busy", Err(InstallError::Busy)),
        ("incomplete", Err(InstallError::Incomplete)),
        ("failed", Err(InstallError::Installer)),
        ("cancelled", Err(InstallError::Cancelled)),
        ("timeout", Err(InstallError::TimedOut)),
        ("changed", Err(InstallError::Changed)),
    ] {
        let mut file = reserve(cache).unwrap();
        assert_eq!(reserve(cache).unwrap_err(), InstallError::Busy);
        file.write_all(text.as_bytes()).unwrap();
        drop(file);
        assert_eq!(consume(cache, running), Some(expected));
        assert_eq!(consume(cache, running), None);
    }
}

// Not on macOS, Linux: only Windows has the PowerShell and the file locks the scripts use.
#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn helper_checks_the_locked_bytes_and_handles_setup_failures() {
    use super::super::tool;

    let root = tempfile::tempdir().unwrap();
    let mut command = native::powershell(concat!(
        include_str!("probe.ps1"),
        "\n",
        include_str!("setup.ps1"),
        "\n",
        include_str!("tests.ps1"),
    ))
    .unwrap();
    command.env("TERN_UPDATE_FIXTURE", root.path());
    let output = tool::run(&mut command, tool::PATIENCE).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
