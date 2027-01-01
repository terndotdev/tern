use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{Value, json};
use tern_protocol::device::DevicePlatform;

use crate::hub::{HubQuery, HubReady, HubRoute};
use crate::local::ios::Keyboards;
use crate::state::{Device, HostStatus, Session};

pub type HostResult<T> = Result<T, Value>;
pub type HostTask<'a, T> = BoxFuture<'a, HostResult<T>>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DeviceTool {
    Hub,
    Agent,
}

/// A host owns its tools and device transport. The service owns the device inventory and
/// thread claims. A host's operations are serialized with changes to those claims.
pub trait DeviceHost: Send + Sync {
    fn summary(&self) -> HostSummary;

    fn inspect(&self) -> HostTask<'_, HostSummary> {
        Box::pin(async { Ok(self.summary()) })
    }

    fn platform_availability(
        &self,
        platform: DevicePlatform,
    ) -> HostTask<'_, Option<PlatformAvailability>> {
        Box::pin(async move {
            Ok(self
                .summary()
                .platforms
                .into_iter()
                .find(|entry| entry.platform == platform))
        })
    }

    fn ensure_ready<'a>(
        &'a self,
        _phase: &'a (dyn Fn(HostStatus, Option<String>) + Send + Sync),
    ) -> HostTask<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn list(&self) -> HostTask<'_, Inventory>;

    /// Android can replace an AVD name with its emulator serial as it boots.
    fn boot<'a>(
        &'a self,
        device: &'a Device,
        workspace_root: Option<&'a str>,
    ) -> HostTask<'a, String>;

    fn attach<'a>(&'a self, _device: &'a Device) -> HostTask<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn release<'a>(&'a self, _session: &'a Session) -> HostTask<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn shutdown<'a>(&'a self, device_id: &'a str, platform: DevicePlatform) -> HostTask<'a, ()>;

    fn detail<'a>(&'a self, device: &'a Device) -> HostTask<'a, Detail>;

    fn action<'a>(&'a self, device: &'a Device, action: &'a Value) -> HostTask<'a, ()>;

    /// Has the iOS simulator `device` type in `language`. `known` is what the calls before it
    /// learned of the simulator's keyboards.
    fn set_keyboard_language<'a>(
        &'a self,
        device: &'a Device,
        _language: &'a str,
        _known: &'a mut Keyboards,
    ) -> HostTask<'a, ()> {
        Box::pin(async { Err(no_keyboard_language(device.platform)) })
    }

    fn update_tool(&self, _tool: DeviceTool) -> HostTask<'_, ()> {
        Box::pin(async {
            Err(operation(
                "update device tool",
                "request_failed",
                json!({ "name": "Error", "message": "Tool installation is unavailable in this device service." }),
            ))
        })
    }

    /// Performs host-side checks before a device is opened, including encoder availability.
    fn prepare_open<'a>(&'a self, _device: &'a Device) -> HostTask<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// The running hub, without starting tools for an incoming proxy request.
    fn hub_ready(&self) -> BoxFuture<'_, Option<HubReady>> {
        Box::pin(async { None })
    }

    /// A cloud host selects its upstream and credentials from its own session table.
    fn route_hub<'a>(
        &'a self,
        _path: &'a str,
        _query: &'a HubQuery,
    ) -> HostTask<'a, Option<HubRoute>> {
        Box::pin(async { Ok(None) })
    }

    fn screenshot<'a>(&'a self, _device: &'a Device) -> HostTask<'a, bytes::Bytes> {
        Box::pin(async {
            Err(operation(
                "screenshot",
                "request_failed",
                json!("Screenshots are unavailable on this host."),
            ))
        })
    }

    fn agent_binding<'a>(
        &'a self,
        _device_id: &'a str,
    ) -> HostTask<'a, Option<crate::AgentBinding>> {
        Box::pin(async { Ok(None) })
    }

    fn has_cloud_cleanup(&self) -> bool {
        false
    }

    fn stop_agent(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    /// Stop helpers. The user owns the simulators and phones.
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HostKind {
    Local,
    Ssh,
    Eas,
    Simlock,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSummary {
    pub id: String,
    pub kind: HostKind,
    pub label: String,
    pub platforms: Vec<PlatformAvailability>,
    pub hub_installed: bool,
    pub agent_device_installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<ToolVersions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_inspection_error: Option<String>,
}

#[derive(Clone, Serialize, serde::Deserialize)]
pub struct PlatformAvailability {
    pub platform: DevicePlatform,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Serialize, serde::Deserialize)]
pub struct ToolVersions {
    pub hub: ToolVersion,
    pub agent: ToolVersion,
}

#[derive(Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolVersion {
    pub required_version: String,
    pub installed_versions: Vec<String>,
    pub running_version: Option<String>,
}

#[derive(Default)]
pub struct Inventory {
    pub devices: Vec<Device>,
    pub detail: Option<String>,
    pub android_discovery_incomplete: bool,
    pub incomplete_platforms: Vec<DevicePlatform>,
    /// Some cloud hosts end devices at their limits. Missing devices lose their claims.
    pub ends_devices: bool,
}

pub struct Detail {
    pub settings: Value,
    pub foreground_app: Value,
}

pub(crate) fn unavailable(host: &HostSummary, reason: &str) -> Value {
    json!({
        "_tag": "DeviceHostUnavailableError",
        "hostId": host.id, "hostLabel": host.label, "reason": reason,
    })
}

/// A device that types text, or a host that runs no commands, has no language to set.
pub(crate) fn no_keyboard_language(platform: DevicePlatform) -> Value {
    json!({
        "_tag": "DeviceActionUnavailableError", "operation": "setKeyboardLanguage",
        "platform": platform, "reason": "unsupported",
    })
}

pub(crate) fn operation(operation: &str, reason: &str, cause: Value) -> Value {
    json!({ "_tag": "DeviceOperationError", "operation": operation, "reason": reason, "cause": cause })
}
