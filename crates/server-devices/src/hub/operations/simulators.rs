//! What simctl says of a Mac's simulators, asked without the hub.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde::Deserialize;

use super::{Device, DevicePlatform, HubOperations, MAX_JSON, SIMCTL_TIMEOUT};

const IOS_RUNTIME: &str = "com.apple.CoreSimulator.SimRuntime.iOS-";

#[derive(Deserialize)]
struct Listed {
    /// The simulators of each runtime, by its identifier. A runtime can have none.
    devices: BTreeMap<String, Vec<Simulator>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Simulator {
    udid: String,
    name: String,
    state: String,
    /// False when the simulator cannot start, as once its runtime was removed.
    #[serde(default)]
    is_available: bool,
}

impl HubOperations {
    /// The iOS simulators this Mac can start, newest runtime first, or why simctl could not
    /// list them. An agent that names no device gets the first when none is on.
    pub(super) async fn ios_simulators(&self) -> Result<Vec<Device>, String> {
        let mut devices = Vec::new();
        for (runtime, simulators) in self.simctl_devices().await? {
            let Some(version) = ios_version(&runtime) else {
                continue;
            };
            devices.extend(
                simulators
                    .into_iter()
                    .filter(|simulator| simulator.is_available)
                    .map(|simulator| Device {
                        booted: simulator.state.eq_ignore_ascii_case("booted"),
                        id: simulator.udid,
                        name: simulator.name,
                        version: version.clone(),
                        platform: DevicePlatform::Ios,
                        physical: false,
                    }),
            );
        }
        devices.sort_by_key(|device| Reverse(version_numbers(&device.version)));
        Ok(devices)
    }

    pub(super) async fn simulator_state(&self, id: &str) -> Option<String> {
        self.simctl_devices()
            .await
            .ok()?
            .into_values()
            .flatten()
            .find(|simulator| simulator.udid.eq_ignore_ascii_case(id))
            .map(|simulator| simulator.state)
    }

    async fn simctl_devices(&self) -> Result<BTreeMap<String, Vec<Simulator>>, String> {
        let output = self
            .run(
                "xcrun",
                &["simctl", "list", "devices", "-j"],
                SIMCTL_TIMEOUT,
                MAX_JSON,
            )
            .await
            .ok_or("the command did not run or finish")?;
        if output.code != 0 {
            return Err(format!("exit code {}", output.code));
        }
        serde_json::from_str::<Listed>(&output.stdout)
            .map(|listed| listed.devices)
            .map_err(|_| "unreadable output".into())
    }
}

/// The version the hub gives a simulator of `runtime`, or `None` for another platform's. It is
/// spelled as the hub spells it, so a simulator reads the same once the hub lists it too.
fn ios_version(runtime: &str) -> Option<String> {
    let version = runtime.strip_prefix(IOS_RUNTIME)?;
    Some(format!("iOS {}", version.replace('-', ".")))
}

fn version_numbers(version: &str) -> Vec<u32> {
    version
        .split(['.', ' '])
        .filter_map(|part| part.parse().ok())
        .collect()
}
