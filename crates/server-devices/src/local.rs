//! The local host owns the packaged tools and loopback hub. Each device platform owns
//! its discovery and platform commands.

mod agent;
pub(crate) mod android;
mod hub;
pub(crate) mod ios;
pub(crate) mod tools;

use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use serde_json::Value;

use self::android::{Android, AndroidSdk};
use self::hub::Hub;
use self::ios::{Helpers, Ios, Keyboards, LanguageHelpers};
use crate::host::{
    Detail, DeviceHost, DeviceTool, HostKind, HostSummary, HostTask, Inventory, unavailable,
};
use crate::hub::{HubCommands, HubReady};
use crate::process::Processes;
use crate::{AgentBinding, Device, DevicePlatform, HostStatus, LOCAL_HOST_ID, Session};

/// What a running hub's platforms run their commands with.
pub(super) struct Commands {
    pub processes: Arc<Processes>,
    /// The Node that runs the hub, for serve-sim's own CLI.
    pub node: String,
    pub helpers: Helpers,
}

trait LocalPlatform: Send + Sync {
    fn detail<'a>(&'a self, commands: &'a Commands, device: &'a Device) -> HostTask<'a, Detail>;
    fn action<'a>(
        &'a self,
        commands: &'a Commands,
        device: &'a Device,
        input: &'a Value,
    ) -> HostTask<'a, ()>;
    fn prepare_open<'a>(
        &'a self,
        _commands: &'a Commands,
        _device: &'a Device,
    ) -> HostTask<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

pub(crate) struct LocalHost {
    hub: Arc<Hub>,
    agent: agent::Agent,
    android: Android,
    ios: Ios,
    languages: Arc<LanguageHelpers>,
}

impl LocalHost {
    pub(super) fn with_processes(base: &Path, processes: Processes) -> Self {
        Self {
            agent: agent::Agent::new(base, processes.clone()),
            hub: Hub::new(base, processes),
            android: Android,
            ios: Ios,
            languages: LanguageHelpers::new(
                base.join("userdata/device/keyboard-language")
                    .to_string_lossy()
                    .into_owned(),
            ),
        }
    }

    fn platform(&self, platform: DevicePlatform) -> &dyn LocalPlatform {
        match platform {
            DevicePlatform::Android => &self.android,
            DevicePlatform::Ios => &self.ios,
        }
    }
}

fn hub_error(reason: &str) -> Value {
    unavailable(
        &HostSummary {
            id: LOCAL_HOST_ID.into(),
            label: "This machine".into(),
            kind: HostKind::Local,
            platforms: Vec::new(),
            hub_installed: false,
            agent_device_installed: false,
            tools: None,
            tool_inspection_error: None,
        },
        reason,
    )
}

impl DeviceHost for LocalHost {
    fn summary(&self) -> HostSummary {
        let tools = self.hub.tools.versions(self.hub.is_running()).ok();
        HostSummary {
            id: LOCAL_HOST_ID.into(),
            label: "This machine".into(),
            kind: HostKind::Local,
            platforms: vec![
                self.ios.availability(&self.hub.processes),
                AndroidSdk::discover(&self.hub.processes).availability(),
            ],
            hub_installed: self.hub.tools.installed(DeviceTool::Hub),
            agent_device_installed: self.hub.tools.installed(DeviceTool::Agent),
            tools,
            tool_inspection_error: None,
        }
    }

    fn ensure_ready<'a>(
        &'a self,
        phase: &'a (dyn Fn(HostStatus, Option<String>) + Send + Sync),
    ) -> HostTask<'a, ()> {
        Box::pin(self.hub.ensure(phase))
    }

    fn list(&self) -> HostTask<'_, Inventory> {
        Box::pin(async { self.hub.operations().await?.0.list().await })
    }

    fn prepare_open<'a>(&'a self, device: &'a Device) -> HostTask<'a, ()> {
        Box::pin(async {
            let (_, commands) = self.hub.operations().await?;
            self.platform(device.platform)
                .prepare_open(&commands, device)
                .await
        })
    }

    fn boot<'a>(
        &'a self,
        device: &'a Device,
        _workspace_root: Option<&'a str>,
    ) -> HostTask<'a, String> {
        Box::pin(async { self.hub.operations().await?.0.boot(device).await })
    }

    fn attach<'a>(&'a self, device: &'a Device) -> HostTask<'a, ()> {
        Box::pin(async { self.hub.operations().await?.0.attach(device).await })
    }

    fn shutdown<'a>(&'a self, id: &'a str, platform: DevicePlatform) -> HostTask<'a, ()> {
        Box::pin(async move { self.hub.operations().await?.0.shutdown(id, platform).await })
    }

    fn detail<'a>(&'a self, device: &'a Device) -> HostTask<'a, Detail> {
        Box::pin(async {
            let (_, commands) = self.hub.operations().await?;
            // The panel reads this as it shows the device, before anyone types there.
            if device.platform == DevicePlatform::Ios && device.booted {
                let processes: Arc<dyn HubCommands> = commands.processes.clone();
                self.languages.prepare(&processes, &device.id).await;
            }
            self.platform(device.platform)
                .detail(&commands, device)
                .await
        })
    }

    fn action<'a>(&'a self, device: &'a Device, input: &'a Value) -> HostTask<'a, ()> {
        Box::pin(async {
            let (_, commands) = self.hub.operations().await?;
            self.platform(device.platform)
                .action(&commands, device, input)
                .await
        })
    }

    fn set_keyboard_language<'a>(
        &'a self,
        device: &'a Device,
        language: &'a str,
        known: &'a mut Keyboards,
    ) -> HostTask<'a, ()> {
        Box::pin(async {
            let (_, commands) = self.hub.operations().await?;
            let processes: Arc<dyn HubCommands> = commands.processes.clone();
            ios::simulator(&commands, device)
                .switch_keyboard_language(&self.languages, &processes, language, known)
                .await
        })
    }

    fn hub_ready(&self) -> BoxFuture<'_, Option<HubReady>> {
        Box::pin(async { self.hub.endpoint().await.map(HubReady::Direct) })
    }

    fn screenshot<'a>(&'a self, device: &'a Device) -> HostTask<'a, Bytes> {
        Box::pin(async { self.hub.operations().await?.0.screenshot(device).await })
    }

    fn update_tool(&self, tool: DeviceTool) -> HostTask<'_, ()> {
        Box::pin(async move {
            let (_, processes) = self.hub.processes.node_and_tools_path();
            self.hub.tools.ensure(tool, &processes).await?;
            self.hub.tools.prune(tool, &processes).await;
            Ok(())
        })
    }

    fn agent_binding<'a>(&'a self, device_id: &'a str) -> HostTask<'a, Option<AgentBinding>> {
        Box::pin(self.agent.bind(device_id))
    }

    fn release<'a>(&'a self, claim: &'a Session) -> HostTask<'a, ()> {
        Box::pin(self.agent.release(claim))
    }

    fn stop_agent(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.agent.stop())
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            tokio::join!(self.agent.stop(), self.hub.stop(), self.languages.stop());
        })
    }
}

#[cfg(test)]
mod tests;
