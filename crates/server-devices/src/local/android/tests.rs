use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::AndroidSdk;
use crate::process::Processes;

/// A scratch home and `PATH`, with no variable naming an SDK.
struct Fixture {
    scratch: tempfile::TempDir,
    processes: Processes,
}

impl Fixture {
    fn new() -> std::io::Result<Self> {
        let scratch = tempfile::tempdir()?;
        let mut processes = Processes::new(scratch.path());
        processes.env.clear();
        processes
            .env
            .insert("HOME".into(), scratch.path().as_os_str().to_owned());
        processes
            .env
            .insert("PATH".into(), scratch.path().join("bin").into_os_string());
        Ok(Self { scratch, processes })
    }

    fn base(&self) -> &Path {
        self.scratch.path()
    }

    /// An SDK with Platform-Tools and the emulator at `relative`.
    fn sdk(&self, relative: &str) -> std::io::Result<PathBuf> {
        let root = self.base().join(relative);
        tool(&root.join("platform-tools/adb"))?;
        tool(&root.join("emulator/emulator"))?;
        Ok(root)
    }

    fn set(&mut self, name: &str, value: &Path) {
        self.processes
            .env
            .insert(name.into(), value.as_os_str().to_owned());
    }
}

fn tool(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(
        path.parent()
            .ok_or_else(|| std::io::Error::other("missing tool directory"))?,
    )?;
    fs::write(path, "#!/bin/sh\n")?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

/// Homebrew's `android-commandlinetools` keeps its SDK under its prefix's `share`, where neither
/// Android Studio's folders nor `PATH` lead.
#[test]
fn a_homebrew_sdk_is_found_after_the_configured_and_android_studio_ones() {
    let mut fixture = Fixture::new().unwrap();
    let homebrew = fixture
        .sdk("homebrew/share/android-commandlinetools")
        .unwrap();
    // What the cask holds before `sdkmanager` installs anything.
    let bare = fixture.base().join("bare/share/android-commandlinetools");
    tool(&bare.join("cmdline-tools/latest/bin/sdkmanager")).unwrap();

    assert_eq!(
        AndroidSdk::discover_among(&fixture.processes, []).root,
        None
    );
    let sdk = AndroidSdk::discover_among(&fixture.processes, [bare, homebrew.clone()]);
    assert_eq!(sdk.root.as_ref(), Some(&homebrew));
    assert!(sdk.adb && sdk.emulator);
    assert!(sdk.availability().available);

    let found =
        |processes: &Processes| AndroidSdk::discover_among(processes, [homebrew.clone()]).root;
    let studio = fixture.sdk("Library/Android/sdk").unwrap();
    assert_eq!(found(&fixture.processes), Some(studio));
    let configured = fixture.sdk("configured").unwrap();
    fixture.set("ANDROID_SDK_ROOT", &configured);
    assert_eq!(found(&fixture.processes), Some(configured));
}

/// The hub, adb and the emulator learn where the SDK is from `ANDROID_HOME` and `PATH`, so an SDK
/// no variable names still reaches them, and a stale deprecated root does not point them at
/// another folder.
#[test]
fn the_found_sdk_reaches_the_tools_environment() {
    let mut fixture = Fixture::new().unwrap();
    let homebrew = fixture
        .sdk("homebrew/share/android-commandlinetools")
        .unwrap();
    let sdk = AndroidSdk::discover_among(&fixture.processes, [homebrew.clone()]);

    let env = sdk.process_env(&fixture.processes);
    assert_eq!(env.get("ANDROID_HOME"), Some(homebrew.as_os_str()));
    assert_eq!(env.get("ANDROID_SDK_ROOT"), None);
    let path: Vec<_> = std::env::split_paths(env.get("PATH").unwrap()).collect();
    assert_eq!(
        path,
        [
            homebrew.join("platform-tools"),
            homebrew.join("emulator"),
            fixture.base().join("bin"),
        ]
    );
    assert_eq!(
        env.find(OsStr::new("adb")),
        Some(homebrew.join("platform-tools/adb"))
    );
    assert_eq!(
        env.find(OsStr::new("emulator")),
        Some(homebrew.join("emulator/emulator"))
    );

    let stale = fixture.base().join("old sdk");
    fixture.set("ANDROID_SDK_ROOT", &stale);
    let sdk = AndroidSdk::discover_among(&fixture.processes, [homebrew.clone()]);
    assert_eq!(sdk.root.as_ref(), Some(&homebrew));
    let env = sdk.process_env(&fixture.processes);
    assert_eq!(env.get("ANDROID_HOME"), Some(homebrew.as_os_str()));
    assert_eq!(env.get("ANDROID_SDK_ROOT"), Some(homebrew.as_os_str()));
}
