//! What simctl says of a Mac's simulators, asked without the hub.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::{HubOperations, MAX_JSON, SIMCTL_TIMEOUT};

#[derive(Deserialize)]
struct Listed {
    /// The simulators of each runtime, by its identifier. A runtime can have none.
    devices: BTreeMap<String, Vec<Simulator>>,
}

#[derive(Deserialize)]
struct Simulator {
    udid: String,
    state: String,
}

impl HubOperations {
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
            .ok_or("command unavailable")?;
        if output.code != 0 {
            return Err(format!("exit code {}", output.code));
        }
        serde_json::from_str::<Listed>(&output.stdout)
            .map(|listed| listed.devices)
            .map_err(|_| "unreadable output".into())
    }
}
