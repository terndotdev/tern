//! The provider-independent device service in own mode.

mod agent;
mod cloud;
mod host;
pub mod hub;
mod lifecycle;
mod local;
pub mod mac_app;
mod process;
mod registry;
mod rpc;
mod ssh;
mod state;

use futures_util::{StreamExt, future::BoxFuture, stream};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{path::Path, sync::Arc};

use serde_json::{Map, Value, json};
pub use tern_protocol::device::DevicePlatform;
use tern_server_store::settings::Settings;
use tokio::sync::Mutex;

pub use agent::{AgentTarget, Binding as AgentBinding};
pub use host::{
    Detail, DeviceHost, DeviceTool, HostKind, HostResult, HostSummary, HostTask, Inventory,
    PlatformAvailability, ToolVersion, ToolVersions,
};
pub use rpc::Request;
pub use state::{Device, HUB_BASE_PATH, HostStatus, LOCAL_HOST_ID, Session, Subscription};

use host::{operation, unavailable};
use local::ios::Keyboards;
use state::{HostStatusEntry, ListedDevice, State, StateFeed};

type HostEntry = (HostSummary, Arc<dyn DeviceHost>);
/// By host and device.
type KeyboardsOfDevices = HashMap<(String, String), Arc<Mutex<Keyboards>>>;

pub struct DeviceService {
    settings: Arc<Settings>,
    hosts: Vec<HostEntry>,
    registry: Option<registry::Registry>,
    shutting_down: AtomicBool,
    state: Arc<StateFeed>,
    /// Readiness, discovery and session changes share a lock, so cleanup never releases a
    /// reopened claim and discovery cannot restore inventory after device support is disabled.
    lifecycle: Arc<Mutex<()>>,
    /// What is known of each simulator's keyboards, held while they change: a language is
    /// set in steps that a second change must not come between.
    keyboards: Mutex<KeyboardsOfDevices>,
}

impl DeviceService {
    pub fn local(settings: Arc<Settings>, base: &Path, cwd: &Path) -> Self {
        Self::local_with_environment(settings, base, cwd, std::iter::empty())
    }

    /// [`local`](Self::local), whose tools run with `environment` over tern-server's own: what
    /// the user's login shell sets, such as `PATH` and `ANDROID_HOME`, when tern started from
    /// Finder without them.
    pub fn local_with_environment(
        settings: Arc<Settings>,
        base: &Path,
        cwd: &Path,
        environment: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        let mut processes = process::Processes::new(cwd);
        processes.env.extend(
            environment
                .into_iter()
                .map(|(name, value)| (name.into(), value.into())),
        );
        let mut devices = Self::new(
            settings,
            [
                Arc::new(local::LocalHost::with_processes(base, processes.clone()))
                    as Arc<dyn DeviceHost>,
            ],
        );
        let registry = registry::Registry::new(base, processes);
        agent::prune_launchers(&registry.state_dir);
        devices.registry = Some(registry);
        devices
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
            registry: None,
            shutting_down: AtomicBool::new(false),
            state: Arc::new(StateFeed::new(state)),
            lifecycle: Arc::default(),
            keyboards: Mutex::default(),
        }
    }

    pub fn subscribe(&self) -> (Value, Subscription) {
        self.state.subscribe()
    }

    fn host(&self, id: &str) -> HostResult<HostEntry> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(
                json!({ "_tag": "DeviceHostUnavailableError", "hostId": id, "reason": "The device service is stopping." }),
            );
        }
        let entry = if let Some(entry) = self.hosts.iter().find(|(summary, _)| summary.id == id) {
            Some(entry.clone())
        } else if let Some(registry) = &self.registry {
            registry.get(id)?
        } else {
            None
        };
        let entry = entry.ok_or_else(|| {
            json!({ "_tag": "DeviceHostUnavailableError", "hostId": id, "reason": "Unknown host." })
        })?;
        self.check_ssh_summary(&entry.0)?;
        Ok(entry)
    }

    // Inspection errors in the published state are recoverable. Only a failed
    // live SSH summary invalidates the host, including callers that only need its id.
    fn check_ssh_summary(&self, summary: &HostSummary) -> HostResult<()> {
        if summary.kind == HostKind::Ssh
            && let Some(failed) = self
                .registry
                .as_ref()
                .map(|registry| registry.ssh(&summary.id))
                .transpose()?
                .flatten()
                .and_then(|host| host.failed_summary())
        {
            let error = unavailable(&failed, ssh::SUMMARY_FAILURE);
            self.state.publish(|state| {
                update_status(
                    state,
                    &failed.id,
                    HostStatus::Failed,
                    failed.tool_inspection_error.clone(),
                );
                if let Some(known) = state.hosts.iter_mut().find(|known| known.id == failed.id) {
                    *known = failed;
                }
            });
            return Err(error);
        }
        Ok(())
    }

    fn all_hosts(&self) -> HostResult<Vec<HostEntry>> {
        let mut hosts = self.hosts.clone();
        if let Some(registry) = &self.registry {
            hosts.extend(registry.entries()?);
        }
        Ok(hosts)
    }

    async fn sync_config(&self) -> HostResult<()> {
        if let Some(registry) = &self.registry {
            let current = self.settings.current();
            let configs = json!({
                "deviceHosts": current["deviceHosts"],
                "easDeviceHosts": current["easDeviceHosts"],
                "simlockDeviceHosts": current["simlockDeviceHosts"],
                "simlockDeviceHostsEnabled": current["simlockDeviceHostsEnabled"],
                "secretProviders": current["secretProviders"],
            });
            let configs = self.settings.for_bridge(&configs);
            let previous = self.state.snapshot().sessions;
            registry
                .reconcile(&self.state, &configs, &self.hosts)
                .await?;
            let remaining = self.state.snapshot().sessions;
            for claim in previous {
                if !remaining
                    .iter()
                    .any(|entry| lifecycle::same_session(entry, &claim))
                {
                    self.remove_agent_launcher(&claim);
                }
            }
        }
        Ok(())
    }

    async fn reload_settings(&self) {
        if self.sync_config().await.is_err() || self.apply_device_settings(false).await.is_err() {
            tracing::warn!("Cannot reload device hosts. Restart tern and retry.");
        }
    }

    /// Apply edits to saved hosts even when clients are only watching the state stream.
    /// The watcher is owned by own mode's server task.
    pub fn watch_device_settings(self: Arc<Self>) -> BoxFuture<'static, ()> {
        Box::pin(self.watch_device_settings_inner())
    }

    async fn watch_device_settings_inner(self: Arc<Self>) {
        let mut changes = self.settings.subscribe();
        // Subscribe first so changes during initial discovery are applied too.
        {
            let _lifecycle = self.lifecycle.lock().await;
            if self.shutting_down.load(Ordering::Acquire) {
                return;
            }
            self.reload_settings().await;
        }
        let mut maintenance = tokio::time::interval(std::time::Duration::from_secs(20));
        maintenance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                change = changes.recv() => {
                    if matches!(change, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        return;
                    }
                    let _lifecycle = self.lifecycle.lock().await;
                    if self.shutting_down.load(Ordering::Acquire) { return; }
                    self.reload_settings().await;
                }
                _ = maintenance.tick() => {
                    if let Ok(_lifecycle) = self.lifecycle.try_lock() {
                        self.maintain_cloud().await;
                    }
                }
            }
        }
    }

    async fn maintain_cloud(&self) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let state = self.state.snapshot();
        let enabled = enabled(&self.settings.current(), "enableDeviceSupport");
        let Ok(hosts) = self.all_hosts() else {
            tracing::warn!("Cannot maintain device hosts. Restart tern.");
            return;
        };
        for (summary, host) in hosts {
            if host.has_cloud_cleanup()
                || (summary.kind == HostKind::Simlock
                    && state
                        .devices
                        .iter()
                        .any(|entry| entry.host_id == summary.id && entry.device.booted))
            {
                if enabled {
                    let _ = self.refresh(&summary, host.as_ref()).await;
                } else {
                    host.stop().await;
                }
            }
        }
    }

    /// Stop local tools and remote hubs while the server can still close their transports.
    pub async fn shutdown_hosts(&self) {
        self.shutting_down.store(true, Ordering::Release);
        if let Some(registry) = &self.registry {
            registry.shutdown.send_replace(true);
        }
        let _lifecycle = self.lifecycle.lock().await;
        stream::iter(self.all_hosts().unwrap_or_else(|_| {
            tracing::warn!("Cannot stop remote hosts after a registry failure.");
            self.hosts.clone()
        }))
        .for_each_concurrent(4, |(_, host)| async move { host.stop().await })
        .await;
    }

    fn update_status(&self, id: &str, status: HostStatus, detail: Option<String>) {
        self.state
            .publish(|state| update_status(state, id, status, detail));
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
        self.publish_inventory(summary, host.summary(), inventory)
    }

    fn publish_inventory(
        &self,
        summary: &HostSummary,
        latest: HostSummary,
        inventory: Inventory,
    ) -> HostResult<()> {
        self.check_ssh_summary(&latest)?;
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
                    let keep = session.host_id != summary.id
                        || inventory.incomplete_platforms.contains(&session.platform)
                        || inventory
                            .devices
                            .iter()
                            .any(|device| device.id == session.device_id);
                    if !keep {
                        self.remove_agent_launcher(session);
                    }
                    keep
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
        if self.check_ssh_summary(summary).is_ok()
            && self.ready(summary, host).await.is_ok()
            && let Err(error) = self.refresh(summary, host).await
        {
            self.failed(&summary.id, &error);
        }
    }

    async fn list(&self) -> HostResult<()> {
        if enabled(&self.settings.current(), "enableDeviceSupport") {
            for (summary, host) in self.all_hosts()? {
                self.list_host(&summary, host.as_ref()).await;
            }
        }
        Ok(())
    }

    async fn inspect(&self) -> HostResult<()> {
        for (summary, host) in self.all_hosts()? {
            let result = host.inspect().await;
            if self.check_ssh_summary(&summary).is_err() {
                continue;
            }
            self.state.publish_if(|state| {
                let Some(known) = state.hosts.iter_mut().find(|known| known.id == summary.id) else {
                    return false;
                };
                match result {
                    Ok(summary) => *known = summary,
                    Err(_) => known.tool_inspection_error = Some(
                        "Cannot check versions. Reconnect the host and check again. Installed tools have not been changed.".into(),
                    ),
                }
                true
            });
        }
        Ok(())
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
        self.apply_device_settings(true).await
    }

    /// Call under the lifecycle lock so persisted flags and claims change together.
    async fn apply_device_settings(&self, configure: bool) -> HostResult<()> {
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
            return Ok(());
        }
        if (!is_enabled && (configure || support_changed)) || (agent_changed && !agent_enabled) {
            for claim in &previous.sessions {
                self.remove_agent_launcher(claim);
            }
        }
        for (_, host) in self.all_hosts()? {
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
            self.list().await?;
        }
        Ok(())
    }
}

fn update_status(state: &mut State, id: &str, status: HostStatus, detail: Option<String>) {
    if id == LOCAL_HOST_ID {
        state.host_status = status;
        state.host_status_detail = Some(detail.clone());
    }
    let entry = state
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

/// How long the tests wait for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
#[cfg(test)]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

#[cfg(test)]
mod tests;
