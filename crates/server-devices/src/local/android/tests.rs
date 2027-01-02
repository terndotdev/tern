use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Mutex;

use serde_json::json;

use super::{AndroidSdk, ORIENTATIONS, action, read_detail};
use crate::hub::{HubCommands, ProcessLimits, ProcessOutput};
use crate::process::{Processes, stand_in};

/// A scratch home and `PATH`, with no variable naming an SDK.
struct Fixture {
    scratch: tempfile::TempDir,
    processes: Processes,
}

impl Fixture {
    fn new() -> std::io::Result<Self> {
        let scratch = tempfile::tempdir()?;
        let mut processes = Processes::alone(scratch.path());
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
        stand_in(&root.join("platform-tools/adb"), TOOL)?;
        stand_in(&root.join("emulator/emulator"), TOOL)?;
        Ok(root)
    }

    fn set(&mut self, name: &str, value: &Path) {
        self.processes
            .env
            .insert(name.into(), value.as_os_str().to_owned());
    }
}

const TOOL: &str = "#!/bin/sh\n";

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
    stand_in(&bare.join("cmdline-tools/latest/bin/sdkmanager"), TOOL).unwrap();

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
        Some(homebrew.join("platform-tools").join(super::adb_name()))
    );
    assert_eq!(
        env.find(OsStr::new("emulator")),
        Some(homebrew.join("emulator").join(super::emulator_name()))
    );

    let stale = fixture.base().join("old sdk");
    fixture.set("ANDROID_SDK_ROOT", &stale);
    let sdk = AndroidSdk::discover_among(&fixture.processes, [homebrew.clone()]);
    assert_eq!(sdk.root.as_ref(), Some(&homebrew));
    let env = sdk.process_env(&fixture.processes);
    assert_eq!(env.get("ANDROID_HOME"), Some(homebrew.as_os_str()));
    assert_eq!(env.get("ANDROID_SDK_ROOT"), Some(homebrew.as_os_str()));
}

/// An `adb` whose device says back how it was turned.
struct Turned {
    size: &'static str,
    /// What the console says of the gravity of an emulator.
    gravity: Mutex<String>,
    /// What the window manager of a device on a cable holds to.
    rotation: Mutex<String>,
}

impl Turned {
    fn new(size: &'static str) -> Self {
        Self {
            size,
            gravity: Mutex::new("0:9.77631:0.812349".into()),
            rotation: Mutex::new("free".into()),
        }
    }

    fn answer(&self, args: &[&str]) -> String {
        match args {
            ["shell", "wm", "size"] => format!("Physical size: {}", self.size),
            ["emu", "sensor", "get", "acceleration"] => {
                format!("acceleration = {}\r\nOK", self.gravity.lock().unwrap())
            }
            ["emu", "sensor", "set", "acceleration", to] => {
                *self.gravity.lock().unwrap() = (*to).to_owned();
                String::new()
            }
            ["shell", "cmd", "window", "user-rotation"] => self.rotation.lock().unwrap().clone(),
            ["shell", "cmd", "window", "user-rotation", to @ ..] => {
                *self.rotation.lock().unwrap() = to.join(" ");
                String::new()
            }
            _ => String::new(),
        }
    }
}

impl HubCommands for Turned {
    fn run<'a>(
        &'a self,
        _: &'a str,
        args: &'a [&'a str],
        _: ProcessLimits,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<ProcessOutput>> + Send + 'a>> {
        // The first two name the device.
        let stdout = self.answer(&args[2..]);
        Box::pin(async move {
            Ok(ProcessOutput {
                stdout,
                stderr: String::new(),
                code: 0,
            })
        })
    }
}

/// Rotate goes on from what this says, also where the app in front does not turn.
#[tokio::test]
async fn a_device_says_which_of_the_four_ways_it_was_turned_to() {
    for size in ["1080x2400", "2560x1600"] {
        for serial in ["emulator-5554", "R5CT"] {
            let device = Turned::new(size);
            for way in ORIENTATIONS {
                let turn = json!({ "type": "setOrientation", "value": way });
                action(&device, serial, &turn).await.unwrap();
                let detail = read_detail(&device, serial).await;
                assert_eq!(detail.settings["orientation"], way, "{serial} {size}");
            }
        }
    }
}

#[tokio::test]
async fn a_device_that_nobody_turned_says_how_it_stands_or_nothing() {
    let upright = Turned::new("1080x2400");
    let detail = read_detail(&upright, "emulator-5554").await;
    assert_eq!(detail.settings["orientation"], "portrait");
    // It turns with the hand that holds it, which tern does not see.
    let held = read_detail(&upright, "R5CT").await;
    assert!(held.settings.get("orientation").is_none());
    // Lying flat it faces no way, and a console that refuses says none.
    for said in ["0.1:0.2:9.81", "", "unknown"] {
        *upright.gravity.lock().unwrap() = said.to_owned();
        let detail = read_detail(&upright, "emulator-5554").await;
        assert!(detail.settings.get("orientation").is_none(), "{said}");
    }
}
