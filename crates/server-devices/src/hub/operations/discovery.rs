//! Device inventory, and what fills it in when the hub misses devices: `adb` and `emulator` for
//! Android, simctl for iOS.

use super::{
    ADB_TIMEOUT, Device, DevicePlatform, HostResult, HubOperations, HubQuery, HubWarning,
    LIST_TIMEOUT, LazyLock, MAX_JSON, Method, Regex, TransferError, bound, invalid_body, lines,
};
use crate::Inventory;
use futures_util::future::{Either, select};
use serde::Deserialize;
use std::pin::pin;

const AVDS_FAILED: &str = "[android-utils] Failed to run `avdmanager list avd`";

#[derive(Deserialize)]
struct HubDevice {
    id: String,
    name: String,
    version: String,
    platform: DevicePlatform,
    booted: bool,
    physical: bool,
}

impl From<HubDevice> for Device {
    fn from(device: HubDevice) -> Self {
        let HubDevice {
            id,
            name,
            version,
            platform,
            booted,
            physical,
        } = device;
        Self {
            id,
            name,
            version,
            platform,
            booted,
            physical,
        }
    }
}

#[derive(Deserialize)]
struct HubList {
    simulators: Vec<HubDevice>,
    emulators: Vec<HubDevice>,
    #[serde(default)]
    errors: Vec<HubWarning>,
}

/// What the platforms' own tools last listed. A listing replaces the devices known before it, and
/// opening one starts with a listing, so without this a tool that fails once would take away
/// the devices only it lists, just as the person opens one.
#[derive(Default)]
pub(super) struct LastSeen {
    simulators: Vec<Device>,
    avds: Vec<String>,
}

/// What the hub and the Android tools found.
struct HubInventory {
    inventory: Inventory,
    /// Whether the hub answered. One that did not cannot start a simulator either.
    answered: bool,
}

impl HubOperations {
    /// The devices of this host. The hub leaves out every simulator that was never used, such as
    /// all of a newly installed runtime's, so simctl is asked too, at the same time as the hub.
    pub async fn list(&self) -> HostResult<Inventory> {
        if !self.discovery.ios {
            return Ok(self.hub_inventory().await?.inventory);
        }
        let hub = pin!(self.hub_inventory());
        let simctl = pin!(self.ios_simulators());
        let (listed, simulators) = match select(hub, simctl).await {
            Either::Left((listed, simctl)) => {
                let listed = listed?;
                let simulators = tokio::time::timeout(self.simctl_grace, simctl)
                    .await
                    .unwrap_or_else(|_| Err("timed out".into()));
                (listed, simulators)
            }
            Either::Right((simulators, hub)) => (hub.await?, simulators),
        };
        let mut inventory = listed.inventory;
        if listed.answered {
            self.add_simulators(&mut inventory, simulators).await;
        }
        Ok(inventory)
    }

    async fn hub_inventory(&self) -> HostResult<HubInventory> {
        let response = self
            .fetch(
                Method::GET,
                "/api/devices",
                &HubQuery::default(),
                None,
                LIST_TIMEOUT,
                MAX_JSON,
            )
            .await;
        let listed: HubList = match response {
            Ok(body) => serde_json::from_slice(&body).map_err(|_| invalid_body("list"))?,
            Err(TransferError::TimedOut) => {
                return Ok(HubInventory {
                    inventory: Inventory {
                        detail: Some(format!(
                            "The device hub did not answer within {} seconds.",
                            LIST_TIMEOUT.as_secs()
                        )),
                        incomplete_platforms: [
                            (DevicePlatform::Ios, self.discovery.ios),
                            (DevicePlatform::Android, self.discovery.android),
                        ]
                        .into_iter()
                        .filter_map(|(platform, available)| available.then_some(platform))
                        .collect(),
                        ..Inventory::default()
                    },
                    answered: false,
                });
            }
            Err(error) => return Err(error.as_device("list")),
        };
        let avds = self.discovery.android && self.discovery.avds;
        let unlisted_ios = listed.simulators.is_empty()
            && listed
                .errors
                .iter()
                .any(|error| ios_listing_failed(&error.message));
        let mut devices: Vec<Device> = listed
            .simulators
            .into_iter()
            .chain(listed.emulators)
            .map(Device::from)
            .collect();
        let mut details: Vec<_> = listed
            .errors
            .iter()
            .filter(|error| report_warning(error, self.discovery.android, avds))
            .map(|error| {
                let head = error_head(error.error.as_deref().unwrap_or_default());
                if head.is_empty() {
                    bound(&error.message)
                } else {
                    bound(&format!("{} {head}", error.message))
                }
            })
            .collect();
        let mut incomplete = false;
        if self.discovery.android
            && listed
                .errors
                .iter()
                .any(|error| error.message.starts_with(AVDS_FAILED))
        {
            if let Some(adb) = self.adb_devices().await {
                for device in adb {
                    if !devices
                        .iter()
                        .any(|known| known.platform == device.platform && known.id == device.id)
                    {
                        devices.push(device);
                    }
                }
            } else {
                incomplete = true;
                details.push("Could not list Android devices (adb devices -l).".into());
            }
        }
        if avds {
            let listed_avds = self
                .run("emulator", &["-list-avds"], ADB_TIMEOUT, MAX_JSON)
                .await;
            let mut last_seen = self.last_seen.lock().await;
            match listed_avds {
                Some(output) if output.code == 0 => {
                    last_seen.avds = lines(&output.stdout).map(str::to_owned).collect();
                }
                failed => {
                    incomplete = true;
                    let reason = failed.map_or_else(
                        || "command unavailable".to_owned(),
                        |output| format!("exit code {}", output.code),
                    );
                    details.push(format!("Could not list Android virtual devices (emulator -list-avds, {reason}). Discovered devices remain available."));
                }
            }
            for name in &last_seen.avds {
                if !devices.iter().any(|device| {
                    device.platform == DevicePlatform::Android && device.name == *name
                }) {
                    devices.push(Device {
                        id: name.clone(),
                        name: name.clone(),
                        platform: DevicePlatform::Android,
                        version: "Android".into(),
                        booted: false,
                        physical: false,
                    });
                }
            }
        }
        Ok(HubInventory {
            inventory: Inventory {
                devices,
                detail: (!details.is_empty()).then(|| details.join("\n")),
                android_discovery_incomplete: incomplete,
                incomplete_platforms: if unlisted_ios {
                    vec![DevicePlatform::Ios]
                } else {
                    Vec::new()
                },
                ends_devices: false,
            },
            answered: true,
        })
    }

    /// Adds the simulators the hub left out. What the hub said of a simulator stays, and its own
    /// devices stay first.
    async fn add_simulators(
        &self,
        inventory: &mut Inventory,
        simulators: Result<Vec<Device>, String>,
    ) {
        let mut last_seen = self.last_seen.lock().await;
        let simulators = match simulators {
            Ok(simulators) => {
                // The hub lists what runs, so a simulator that only this remembers is off.
                last_seen.simulators = simulators
                    .iter()
                    .cloned()
                    .map(|simulator| Device {
                        booted: false,
                        ..simulator
                    })
                    .collect();
                // This is every simulator, also when the hub's own call to simctl failed.
                inventory
                    .incomplete_platforms
                    .retain(|platform| *platform != DevicePlatform::Ios);
                simulators
            }
            // The hub could not list them either: its own warning is there, and the simulators
            // known before stay.
            Err(_)
                if inventory
                    .incomplete_platforms
                    .contains(&DevicePlatform::Ios) =>
            {
                return;
            }
            Err(reason) => {
                let warning = format!(
                    "Could not check for iOS Simulators that were never used (xcrun simctl list devices, {reason}). Discovered devices remain available."
                );
                inventory.detail = Some(match inventory.detail.take() {
                    Some(detail) => format!("{detail}\n{warning}"),
                    None => warning,
                });
                last_seen.simulators.clone()
            }
        };
        for simulator in simulators {
            if !inventory.devices.iter().any(|known| {
                known.platform == simulator.platform && known.id.eq_ignore_ascii_case(&simulator.id)
            }) {
                inventory.devices.push(simulator);
            }
        }
    }

    async fn adb_devices(&self) -> Option<Vec<Device>> {
        let listed = self
            .run("adb", &["devices", "-l"], ADB_TIMEOUT, MAX_JSON)
            .await
            .filter(|output| output.code == 0)?;
        let mut devices = Vec::new();
        for line in listed.stdout.lines() {
            let mut words = line.split_whitespace();
            let Some(serial) = words.next() else { continue };
            if words.next() != Some("device") || serial.starts_with('-') {
                continue;
            }
            let property_output = self
                .run(
                    "adb",
                    &["-s", serial, "shell", "getprop"],
                    ADB_TIMEOUT,
                    MAX_JSON,
                )
                .await;
            let properties: std::collections::BTreeMap<_, _> = property_output
                .as_ref()
                .into_iter()
                .flat_map(|output| output.stdout.lines())
                .filter_map(|line| {
                    line.trim()
                        .strip_prefix('[')?
                        .strip_suffix(']')?
                        .split_once("]: [")
                })
                .collect();
            let emulator = ["ro.kernel.qemu", "ro.boot.qemu"]
                .iter()
                .any(|key| properties.get(key) == Some(&"1"));
            let name = if emulator {
                let avd = self
                    .run(
                        "adb",
                        &["-s", serial, "emu", "avd", "name"],
                        ADB_TIMEOUT,
                        MAX_JSON,
                    )
                    .await;
                avd.as_ref()
                    .and_then(|output| {
                        lines(&output.stdout).find(|line| *line != "OK" && !line.starts_with("KO"))
                    })
                    .unwrap_or(serial)
                    .to_owned()
            } else {
                properties.get("ro.product.model").map_or_else(
                    || serial.to_owned(),
                    |model| {
                        [
                            properties.get("ro.product.manufacturer").copied(),
                            Some(*model),
                        ]
                        .into_iter()
                        .flatten()
                        .filter(|label| !label.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ")
                    },
                )
            };
            let version = properties
                .get("ro.build.version.release")
                .filter(|release| !release.is_empty())
                .map_or_else(
                    || "Android".into(),
                    |release| {
                        let suffix = if release.bytes().all(|byte| byte.is_ascii_digit()) {
                            ".0"
                        } else {
                            ""
                        };
                        format!("Android {release}{suffix}")
                    },
                );
            devices.push(Device {
                id: serial.into(),
                name,
                version,
                platform: DevicePlatform::Android,
                booted: true,
                physical: !emulator,
            });
        }
        Some(devices)
    }
}

fn error_head(text: &str) -> String {
    text.lines()
        .take_while(|line| {
            let trimmed = line.trim_start();
            !(line.len() != trimmed.len() && trimmed.starts_with("at "))
        })
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn report_warning(error: &HubWarning, android: bool, avds: bool) -> bool {
    static MISSING_PLIST: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"/CoreSimulator/Devices/[^/]+/device\.plist:$"));
    static ENOENT: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r#"(?:^Error:\s*ENOENT:|\bcode:\s*['"]ENOENT['"])"#));
    let message = &error.message;
    let expected_android = !android && message.starts_with("[android-utils] ")
        || !avds && message.starts_with(AVDS_FAILED);
    let deleted_simulator = message
        .starts_with("[apple-utils] Failed to read CoreSimulator plist at ")
        && MISSING_PLIST
            .as_ref()
            .is_ok_and(|pattern| pattern.is_match(message))
        && ENOENT
            .as_ref()
            .is_ok_and(|pattern| pattern.is_match(error.error.as_deref().unwrap_or("")));
    !(expected_android || deleted_simulator)
}

fn ios_listing_failed(message: &str) -> bool {
    static FAILURE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r"^\[apple-utils\] (?:Failed to (?:run `xcrun simctl list devices|parse JSON output:|list devices:)|`xcrun simctl list devices --json` did not respond within )",
        )
    });
    FAILURE
        .as_ref()
        .is_ok_and(|pattern| pattern.is_match(message))
}

#[cfg(test)]
mod tests;
