//! Renaming the new app into place, and on macOS unpacking and checking a
//! release archive with the system's own tools.

use std::fs;
use std::path::Path;

use super::*;

fn app(folder: &Path, marker: &str) -> PathBuf {
    let app = folder.join("tern.app");
    fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    fs::write(app.join("Contents/MacOS/tern"), marker).unwrap();
    app
}

fn marker(app: &Path) -> String {
    fs::read_to_string(app.join("Contents/MacOS/tern")).unwrap()
}

#[test]
fn finds_the_bundle_the_executable_is_in() {
    assert_eq!(
        bundle_of(Path::new("/Applications/tern.app/Contents/MacOS/tern")),
        Some(PathBuf::from("/Applications/tern.app"))
    );
    for path in [
        "/Users/me/tern/target/debug/tern",
        "/Applications/tern.app/Contents/Resources/tern",
        "/tern",
    ] {
        assert_eq!(bundle_of(Path::new(path)), None, "{path}");
    }
}

#[test]
fn the_requirement_pins_what_the_platform_table_does() {
    let table: serde_json::Value =
        serde_json::from_str(include_str!("../../../../.github/release-platforms.json")).unwrap();
    let macos = table["platforms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|platform| platform["id"] == "macos")
        .unwrap();
    assert_eq!(macos["signer"]["team-id"], TEAM_ID);
    let bundle = include_str!("../../../../scripts/bundle-macos.sh");
    assert!(bundle.contains(&format!("<string>{BUNDLE_ID}</string>")));
    assert_eq!(
        requirement(),
        format!(
            "identifier \"{BUNDLE_ID}\" and anchor apple generic and certificate leaf[subject.OU] = \"{TEAM_ID}\""
        )
    );
}

#[test]
fn swaps_the_new_app_into_place_and_keeps_the_old_one_aside() {
    let root = tempfile::tempdir().unwrap();
    let bundle = app(root.path(), "old");
    let staging = staging_beside(&bundle).unwrap();
    let new = app(&staging.join("unpacked"), "new");
    swap(&bundle, &new, &staging).unwrap();
    assert_eq!(marker(&bundle), "new");
    assert_eq!(marker(&staging.join("previous.app")), "old");
}

#[test]
fn a_failed_swap_puts_the_installed_app_back() {
    let root = tempfile::tempdir().unwrap();
    let bundle = app(root.path(), "old");
    let staging = staging_beside(&bundle).unwrap();
    let missing = staging.join("unpacked/tern.app");
    assert!(matches!(
        swap(&bundle, &missing, &staging),
        Err(InstallError::Replace { .. })
    ));
    assert_eq!(marker(&bundle), "old");
    assert!(!staging.join("previous.app").exists());
}

#[test]
fn staging_folders_sit_beside_the_app_and_never_collide() {
    let root = tempfile::tempdir().unwrap();
    let bundle = app(root.path(), "old");
    let first = staging_beside(&bundle).unwrap();
    let second = staging_beside(&bundle).unwrap();
    assert_ne!(first, second);
    assert_eq!(first.parent(), Some(root.path()));
    assert!(writable_beside(&bundle));
}

// Not on Linux, Windows: only macOS has the `ditto` and `codesign` these run.
#[cfg(target_os = "macos")]
mod macos {
    use std::process::Command;

    use super::*;
    use crate::release::{Release, Version, sha256_hex};

    /// A stand-in app with the Info.plist the updater reads, packed as
    /// `scripts/bundle-macos-zip.sh` packs a release.
    fn archive(root: &Path, version: &str, extra: bool) -> (PathBuf, Release) {
        let source = root.join("source");
        let app = app(&source, "new");
        fs::write(
            app.join("Contents/Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                 <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>\n"
            ),
        )
        .unwrap();
        let archive = root.join("tern.zip");
        let mut command = Command::new("/usr/bin/ditto");
        if extra {
            fs::write(source.join("payload.txt"), "extra").unwrap();
            command.args(["-c", "-k"]).arg(&source);
        } else {
            command
                .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
                .arg(&app);
        }
        assert!(command.arg(&archive).status().unwrap().success());
        let release = Release {
            asset: crate::Asset::Mac,
            version: Version::parse("1.20261226.0").unwrap(),
            sha256: sha256_hex(&fs::read(&archive).unwrap()),
            size: fs::metadata(&archive).unwrap().len(),
        };
        (archive, release)
    }

    #[test]
    fn unpacks_the_app_and_reads_its_version() {
        let root = tempfile::tempdir().unwrap();
        let (archive, _) = archive(root.path(), "1.20261226.0", false);
        let staging = root.path().join("staging");
        fs::create_dir(&staging).unwrap();
        let app = super::super::macos::unpack(&archive, &staging).unwrap();
        assert_eq!(marker(&app), "new");
        assert_eq!(
            super::super::macos::bundle_version(&app)
                .unwrap()
                .as_deref(),
            Some("1.20261226.0")
        );
    }

    #[test]
    fn an_archive_with_more_than_the_app_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let (archive, _) = archive(root.path(), "1.20261226.0", true);
        let staging = root.path().join("staging");
        fs::create_dir(&staging).unwrap();
        assert_eq!(
            super::super::macos::unpack(&archive, &staging),
            Err(InstallError::Contents)
        );
    }

    #[test]
    fn an_app_of_another_version_or_signer_leaves_the_installed_one() {
        for (version, expected) in [
            (
                "1.20261219.0",
                InstallError::Version {
                    expected: Version::parse("1.20261226.0").unwrap(),
                    found: "1.20261219.0".into(),
                },
            ),
            // The stand-in is unsigned, as a tampered app would be.
            ("1.20261226.0", InstallError::Signature),
        ] {
            let root = tempfile::tempdir().unwrap();
            let installed = root.path().join("Applications");
            let bundle = app(&installed, "old");
            let (archive, release) = archive(root.path(), version, false);
            assert_eq!(install(&archive, &release, &bundle), Err(expected));
            assert_eq!(marker(&bundle), "old");
            // Nothing is left beside the app.
            assert_eq!(fs::read_dir(&installed).unwrap().count(), 1);
        }
    }

    #[test]
    fn an_archive_changed_since_its_check_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("Applications");
        let bundle = app(&installed, "old");
        let (archive, mut release) = archive(root.path(), "1.20261226.0", false);
        release.sha256 = "0".repeat(64);
        assert_eq!(
            install(&archive, &release, &bundle),
            Err(InstallError::Changed)
        );
    }

    #[test]
    fn a_build_outside_a_bundle_or_unsigned_does_not_update() {
        assert_eq!(
            availability(Path::new("/Users/me/tern/target/debug/tern")),
            Err(Unavailable::NotBundled)
        );
        let root = tempfile::tempdir().unwrap();
        let bundle = app(root.path(), "local");
        assert_eq!(
            availability(&bundle.join("Contents/MacOS/tern")),
            Err(Unavailable::NotReleased)
        );
    }
}
