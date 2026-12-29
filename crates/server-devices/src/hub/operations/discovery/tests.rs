//! Listing simulators when the hub leaves some out, with simctl saying what the Mac has.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use url::Url;

use super::super::tests::{read_request, respond};
use super::super::{Discovery, HubCommands, HubEndpoint, ProcessLimits, ProcessOutput};
use super::{DevicePlatform, HubOperations, Inventory};

const USED: &str = "00000000-0000-4000-8000-000000000001";
const NEVER_USED: &str = "00000000-0000-4000-8000-000000000002";
const RUNTIME_REMOVED: &str = "00000000-0000-4000-8000-000000000003";
const WATCH: &str = "00000000-0000-4000-8000-000000000004";

/// A hub that lists `listed`, starts any simulator, and sends each request it got to `seen`.
async fn hub(listed: Value) -> (u16, tokio::sync::mpsc::UnboundedReceiver<(String, Value)>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tell, seen) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (line, body) = read_request(&mut stream).await;
            let answer = if line.starts_with("GET /api/devices ") {
                listed.clone()
            } else {
                json!({ "ok": true })
            };
            respond(&mut stream, 200, &answer).await;
            let _ = tell.send((line, body));
        }
    });
    (port, seen)
}

/// The hub's list on a Mac where one simulator was used and one emulator runs. It leaves out
/// every simulator that was never used.
fn hub_list() -> Value {
    json!({
        "simulators": [{
            "id": USED, "name": "iPhone Test", "version": "iOS 26.5",
            "platform": "ios", "booted": true, "physical": false,
        }],
        "emulators": [{
            "id": "emulator-5554", "name": "Pixel Test", "version": "Android 16.0",
            "platform": "android", "booted": true, "physical": false,
        }],
        "errors": [],
    })
}

/// What `simctl list devices -j` prints there, trimmed to what tern reads.
fn simctl_list() -> Value {
    json!({ "devices": {
        "com.apple.CoreSimulator.SimRuntime.iOS-26-5": [
            { "udid": USED, "name": "iPhone Test", "state": "Booted", "isAvailable": true },
        ],
        "com.apple.CoreSimulator.SimRuntime.iOS-27-3": [
            { "udid": NEVER_USED, "name": "iPhone New", "state": "Shutdown", "isAvailable": true },
        ],
        "com.apple.CoreSimulator.SimRuntime.iOS-18-6": [
            {
                "udid": RUNTIME_REMOVED, "name": "iPhone Old", "state": "Shutdown",
                "isAvailable": false, "availabilityError": "runtime profile not found",
            },
        ],
        "com.apple.CoreSimulator.SimRuntime.watchOS-26-5": [
            { "udid": WATCH, "name": "Watch Test", "state": "Shutdown", "isAvailable": true },
        ],
    }})
}

fn operations(port: u16, commands: Arc<dyn HubCommands>, ios: bool) -> HubOperations {
    HubOperations::new(
        "test".into(),
        HubEndpoint::new(
            Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(),
            Some("hub-token"),
        )
        .unwrap(),
        commands,
        Discovery {
            ios,
            android: false,
            avds: false,
        },
    )
}

fn ids(inventory: &Inventory) -> Vec<&str> {
    inventory
        .devices
        .iter()
        .map(|device| device.id.as_str())
        .collect()
}

enum Simctl {
    Prints(String),
    Exits(i32),
    /// xcrun is not there, or could not be started.
    Missing,
    Hangs,
}

impl HubCommands for Simctl {
    fn run<'a>(
        &'a self,
        program: &'a str,
        args: &'a [&'a str],
        _limits: ProcessLimits,
    ) -> BoxFuture<'a, io::Result<ProcessOutput>> {
        assert_eq!(
            (program, args),
            ("xcrun", &["simctl", "list", "devices", "-j"][..])
        );
        Box::pin(async move {
            let (stdout, code) = match self {
                Self::Prints(text) => (text.clone(), 0),
                Self::Exits(code) => (String::new(), *code),
                Self::Missing => return Err(io::ErrorKind::NotFound.into()),
                Self::Hangs => std::future::pending().await,
            };
            Ok(ProcessOutput {
                stdout,
                stderr: String::new(),
                code,
            })
        })
    }
}

/// The two ways a Mac's commands run, on this machine and through SSH, each with an `xcrun` that
/// prints [`simctl_list`]. The fake `ssh` runs the remote command line here.
#[cfg(unix)]
fn macs(home: &std::path::Path) -> [(&'static str, Arc<dyn HubCommands>); 2] {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use crate::process::Processes;
    use crate::ssh::command::{Config, Ssh};

    const OWNER: &str = "aabbccddeeff001122334455";
    // The folder an SSH host's commands look in first.
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(home.join(".tern/device/hosts").join(OWNER)).unwrap();
    fs::write(home.join("simulators.json"), simctl_list().to_string()).unwrap();
    for (name, script) in [
        (
            "xcrun",
            "#!/bin/sh\n[ \"$*\" = 'simctl list devices -j' ] || exit 64\nexec /bin/cat \"$HOME/simulators.json\"\n",
        ),
        (
            "ssh",
            "#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done\nshift 2\nexec /bin/sh -c \"$*\"\n",
        ),
    ] {
        let path = bin.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut processes = Processes::new(home);
    processes.env.clear();
    processes.env.insert("HOME".into(), home.into());
    processes.env.insert(
        "PATH".into(),
        format!("{}:/usr/bin:/bin", bin.display()).into(),
    );
    let config = Config {
        id: "remote".into(),
        label: "Fake remote".into(),
        target: "remote".into(),
        port: None,
        identity_file: None,
    };
    [
        ("this Mac", Arc::new(processes.clone())),
        (
            "an SSH Mac",
            Arc::new(Ssh::new(config, processes, OWNER.into())),
        ),
    ]
}

/// After Xcode installed a new iOS runtime, its simulators were missing from the device list
/// until each had been started once outside tern: the hub lists only those that were used.
#[cfg(unix)]
#[tokio::test]
async fn a_simulator_that_was_never_used_is_listed_and_starts_on_this_mac_and_over_ssh() {
    let home = tempfile::tempdir().unwrap();
    for (mac, commands) in macs(home.path()) {
        let (port, mut seen) = hub(hub_list()).await;
        let operations = operations(port, commands, true);

        let inventory = operations.list().await.unwrap();

        assert_eq!(
            ids(&inventory),
            [USED, "emulator-5554", NEVER_USED],
            "{mac}"
        );
        assert_eq!(inventory.detail, None, "{mac}");
        assert!(inventory.incomplete_platforms.is_empty(), "{mac}");
        let added = &inventory.devices[2];
        assert_eq!(added.platform, DevicePlatform::Ios);
        assert_eq!(
            (added.name.as_str(), added.version.as_str()),
            ("iPhone New", "iOS 27.3")
        );
        assert!(!added.booted && !added.physical);

        assert_eq!(operations.boot(added).await, Ok(NEVER_USED.into()), "{mac}");
        let mut requests = Vec::new();
        while let Ok(request) = seen.try_recv() {
            requests.push(request);
        }
        assert_eq!(
            requests[1..],
            [
                (
                    "POST /api/devices/boot HTTP/1.1".into(),
                    json!({ "platform": "ios", "id": NEVER_USED, "name": "iPhone New" })
                ),
                (
                    "POST /vendor/serve-sim/grid/api/start HTTP/1.1".into(),
                    json!({ "udid": NEVER_USED })
                ),
            ],
            "{mac}"
        );
    }
}

#[tokio::test]
async fn a_runtime_without_simulators_adds_nothing_and_warns_of_nothing() {
    let (port, _seen) = hub(hub_list()).await;
    let simctl = json!({ "devices": {
        "com.apple.CoreSimulator.SimRuntime.iOS-26-5": [
            { "udid": USED, "name": "iPhone Test", "state": "Booted", "isAvailable": true },
        ],
        "com.apple.CoreSimulator.SimRuntime.iOS-27-3": [],
    }});
    let operations = operations(port, Arc::new(Simctl::Prints(simctl.to_string())), true);

    let inventory = operations.list().await.unwrap();

    assert_eq!(ids(&inventory), [USED, "emulator-5554"]);
    assert_eq!(inventory.detail, None);
    assert!(inventory.incomplete_platforms.is_empty());
}

#[tokio::test]
async fn the_hub_list_stays_whole_when_simctl_fails_or_is_slow() {
    for (simctl, reason) in [
        (Simctl::Exits(72), "exit code 72"),
        (Simctl::Missing, "command unavailable"),
        (Simctl::Prints("xcrun: note".into()), "unreadable output"),
        (Simctl::Hangs, "timed out"),
    ] {
        let (port, _seen) = hub(hub_list()).await;
        let mut operations = operations(port, Arc::new(simctl), true);
        operations.simctl_grace = Duration::from_millis(50);

        let started = tokio::time::Instant::now();
        let inventory = operations.list().await.unwrap();

        assert!(started.elapsed() < Duration::from_secs(5), "{reason}");
        assert_eq!(ids(&inventory), [USED, "emulator-5554"], "{reason}");
        // Marking iOS incomplete would drop the simulators the hub did list.
        assert!(inventory.incomplete_platforms.is_empty(), "{reason}");
        assert_eq!(
            inventory.detail,
            Some(format!(
                "Could not check for iOS Simulators that were never used (xcrun simctl list devices, {reason}). Discovered devices remain available."
            ))
        );
    }
}

#[tokio::test]
async fn simctl_stands_in_when_the_hub_cannot_list_simulators() {
    let warning = "[apple-utils] Failed to run `xcrun simctl list devices --json`:";
    let failed = json!({
        "simulators": [], "emulators": [], "errors": [{ "message": warning }],
    });

    let (port, _seen) = hub(failed.clone()).await;
    let listing = Simctl::Prints(simctl_list().to_string());
    let inventory = operations(port, Arc::new(listing), true)
        .list()
        .await
        .unwrap();
    assert_eq!(ids(&inventory), [USED, NEVER_USED]);
    assert!(inventory.devices[0].booted);
    assert!(inventory.incomplete_platforms.is_empty());

    // Neither could list them: the simulators known from before stay, with one warning.
    let (port, _seen) = hub(failed).await;
    let inventory = operations(port, Arc::new(Simctl::Exits(1)), true)
        .list()
        .await
        .unwrap();
    assert!(inventory.devices.is_empty());
    assert_eq!(inventory.incomplete_platforms, [DevicePlatform::Ios]);
    assert_eq!(inventory.detail.as_deref(), Some(warning));
}

#[tokio::test]
async fn a_host_without_simulators_never_runs_simctl() {
    let (port, _seen) = hub(json!({ "simulators": [], "emulators": [] })).await;
    // It would leave a warning if it ran.
    let operations = operations(port, Arc::new(Simctl::Missing), false);

    let inventory = operations.list().await.unwrap();

    assert!(inventory.devices.is_empty());
    assert_eq!(inventory.detail, None);
}
