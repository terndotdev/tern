//! The provider-independent device service in own mode.

mod host;
pub mod hub;
mod lifecycle;
mod local;
mod rpc;
mod state;

use std::{path::Path, sync::Arc};

use serde_json::{Map, Value, json};
pub use tern_protocol::device::DevicePlatform;
use tern_server_store::settings::Settings;
use tokio::sync::Mutex;

pub use host::{
    Detail, DeviceHost, DeviceTool, HostKind, HostResult, HostSummary, HostTask, Inventory,
    PlatformAvailability, ToolVersion, ToolVersions,
};
pub use rpc::Request;
pub use state::{Device, HUB_BASE_PATH, HostStatus, LOCAL_HOST_ID, Session, Subscription};

use host::{operation, unavailable};
use state::{HostStatusEntry, ListedDevice, State, StateFeed};

pub struct DeviceService {
    settings: Arc<Settings>,
    hosts: Vec<(HostSummary, Arc<dyn DeviceHost>)>,
    state: StateFeed,
    /// Readiness, discovery and session changes share a lock, so cleanup never releases a
    /// reopened claim and discovery cannot restore inventory after device support is disabled.
    lifecycle: Arc<Mutex<()>>,
}

impl DeviceService {
    pub fn local(settings: Arc<Settings>, base: &Path, cwd: &Path) -> Self {
        Self::new(
            settings,
            [Arc::new(local::LocalHost::new(base, cwd)) as Arc<dyn DeviceHost>],
        )
    }

    pub fn new(
        settings: Arc<Settings>,
        hosts: impl IntoIterator<Item = Arc<dyn DeviceHost>>,
    ) -> Self {
        let settings_value = settings.current();
        let hosts: Vec<_> = hosts
            .into_iter()
            .map(|host| (host.summary(), host))
            .collect();
        let state = State {
            hosts: hosts.iter().map(|(summary, _)| summary.clone()).collect(),
            host_status: initial_status(&settings_value),
            agent_access_enabled: enabled(&settings_value, "enableAgentDeviceAccess"),
            onboarding_completed: enabled(&settings_value, "deviceOnboardingCompleted"),
            ..State::default()
        };
        Self {
            settings,
            hosts,
            state: StateFeed::new(state),
            lifecycle: Arc::default(),
        }
    }

    pub fn subscribe(&self) -> (Value, Subscription) {
        self.state.subscribe()
    }

    fn host(&self, id: &str) -> HostResult<&(HostSummary, Arc<dyn DeviceHost>)> {
        self.hosts.iter().find(|(summary, _)| summary.id == id).ok_or_else(|| {
            json!({ "_tag": "DeviceHostUnavailableError", "hostId": id, "reason": "Unknown host." })
        })
    }

    fn update_status(&self, id: &str, status: HostStatus, detail: Option<String>) {
        self.state.publish(|state| {
            if id == LOCAL_HOST_ID {
                state.host_status = status;
                state.host_status_detail = Some(detail.clone());
            }
            let entry =
                state
                    .host_statuses
                    .entry(id.to_owned())
                    .or_insert_with(|| HostStatusEntry {
                        status,
                        detail: None,
                        android_discovery_incomplete: false,
                        incomplete_platforms: Vec::new(),
                    });
            entry.status = status;
            entry.detail = detail;
        });
    }

    async fn ready(&self, summary: &HostSummary, host: &dyn DeviceHost) -> HostResult<()> {
        if !enabled(&self.settings.current(), "enableDeviceSupport") {
            return Err(unavailable(
                summary,
                "Device support is off. Enable it in the Device panel before installing or starting device tools.",
            ));
        }
        host.ensure_ready(&|status, detail| self.update_status(&summary.id, status, detail))
            .await
            .inspect_err(|error| self.failed(&summary.id, error))?;
        let state = self.state.snapshot();
        if state
            .host_statuses
            .get(&summary.id)
            .is_none_or(|entry| entry.status != HostStatus::Ready)
        {
            self.update_status(&summary.id, HostStatus::Ready, None);
        }
        Ok(())
    }

    fn failed(&self, id: &str, error: &Value) {
        let detail = error["reason"]
            .as_str()
            .unwrap_or("Device discovery failed.");
        self.update_status(id, HostStatus::Failed, Some(detail.into()));
    }

    async fn refresh(&self, summary: &HostSummary, host: &dyn DeviceHost) -> HostResult<()> {
        let inventory = host.list().await?;
        let latest = host.summary();
        self.state.publish(|state| {
            if let Some(known) = state.hosts.iter_mut().find(|known| known.id == summary.id) {
                *known = latest;
            }
            if summary.id == LOCAL_HOST_ID {
                state.host_status_detail = Some(inventory.detail.clone());
            }
            state.devices.retain(|device| {
                device.host_id != summary.id
                    || inventory
                        .incomplete_platforms
                        .contains(&device.device.platform)
            });
            if inventory.ends_devices {
                state.sessions.retain(|session| {
                    session.host_id != summary.id
                        || inventory.incomplete_platforms.contains(&session.platform)
                        || inventory
                            .devices
                            .iter()
                            .any(|device| device.id == session.device_id)
                });
            }
            state.devices.extend(
                inventory
                    .devices
                    .into_iter()
                    .filter(|device| !inventory.incomplete_platforms.contains(&device.platform))
                    .map(|device| ListedDevice {
                        host_id: summary.id.clone(),
                        device,
                    }),
            );
            state.host_statuses.insert(
                summary.id.clone(),
                HostStatusEntry {
                    status: HostStatus::Ready,
                    detail: inventory.detail,
                    android_discovery_incomplete: inventory.android_discovery_incomplete,
                    incomplete_platforms: inventory.incomplete_platforms,
                },
            );
        });
        Ok(())
    }

    async fn list_host(&self, summary: &HostSummary, host: &dyn DeviceHost) {
        if summary.kind == HostKind::Local
            && !host
                .summary()
                .platforms
                .iter()
                .any(|platform| platform.available)
        {
            return;
        }
        if self.ready(summary, host).await.is_ok()
            && let Err(error) = self.refresh(summary, host).await
        {
            self.failed(&summary.id, &error);
        }
    }

    async fn list(&self) {
        if enabled(&self.settings.current(), "enableDeviceSupport") {
            for (summary, host) in &self.hosts {
                self.list_host(summary, host.as_ref()).await;
            }
        }
    }

    async fn inspect(&self) {
        for (summary, host) in &self.hosts {
            let result = host.inspect().await;
            self.state.publish(|state| {
                let known = state.hosts.iter_mut().find(|known| known.id == summary.id).expect("known host");
                match result {
                    Ok(summary) => *known = summary,
                    Err(_) => known.tool_inspection_error = Some(
                        "Cannot check versions. Reconnect the host and check again. Installed tools have not been changed.".into(),
                    ),
                }
            });
        }
    }

    async fn configure(&self, input: &Value) -> HostResult<()> {
        let patch: Map<String, Value> = [
            ("enabled", "enableDeviceSupport"),
            ("agentAccessEnabled", "enableAgentDeviceAccess"),
            ("onboardingCompleted", "deviceOnboardingCompleted"),
        ]
        .into_iter()
        .filter_map(|(input_key, setting)| {
            input
                .get(input_key)
                .map(|value| (setting.to_owned(), value.clone()))
        })
        .collect();
        self.settings
            .update(&json!({ "patch": patch }))
            .await
            .map_err(|cause| operation("configure", "settings_failed", cause))?;
        self.apply_device_settings(true).await;
        Ok(())
    }

    /// Follow saved settings even when no provider bridge is attached.
    pub async fn watch_device_settings(self: Arc<Self>) {
        let mut changes = self.settings.subscribe();
        loop {
            {
                let _lifecycle = self.lifecycle.lock().await;
                self.apply_device_settings(false).await;
            }
            match changes.recv().await {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    }

    /// Call under the lifecycle lock so persisted flags and claims change together.
    async fn apply_device_settings(&self, configure: bool) {
        let settings = self.settings.current();
        let previous = self.state.snapshot();
        let is_enabled = enabled(&settings, "enableDeviceSupport");
        let agent_enabled = enabled(&settings, "enableAgentDeviceAccess");
        let onboarding = enabled(&settings, "deviceOnboardingCompleted");
        let support_changed = (previous.host_status != HostStatus::Disabled) != is_enabled;
        let agent_changed = previous.agent_access_enabled != agent_enabled;
        if !configure
            && !support_changed
            && !agent_changed
            && previous.onboarding_completed == onboarding
        {
            return;
        }
        for (_, host) in &self.hosts {
            if !is_enabled && (configure || support_changed) {
                host.stop().await;
            } else if is_enabled && agent_changed && !agent_enabled {
                host.stop_agent().await;
            }
        }
        self.state.publish(|state| {
            if configure || support_changed {
                state.host_status = initial_status(&settings);
                state.host_status_detail = Some(None);
                state.host_statuses.clear();
            }
            state.agent_access_enabled = agent_enabled;
            state.onboarding_completed = onboarding;
            if !is_enabled {
                state.devices.clear();
                state.sessions.clear();
                state.booting_devices = Some(Vec::new());
            }
        });
        if configure || support_changed {
            self.list().await;
        }
    }
}

fn enabled(settings: &Value, key: &str) -> bool {
    settings[key] == true
}

fn initial_status(settings: &Value) -> HostStatus {
    if enabled(settings, "enableDeviceSupport") {
        HostStatus::Idle
    } else {
        HostStatus::Disabled
    }
}

#[cfg(test)]
mod tests;
