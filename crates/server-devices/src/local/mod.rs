//! The local host's inventory shape before platform support is installed in the service.

use serde_json::Value;
use tern_protocol::device::DevicePlatform;

use crate::host::{
    Detail, DeviceHost, HostKind, HostSummary, HostTask, Inventory, PlatformAvailability,
    ToolVersion, ToolVersions, unavailable,
};
use crate::state::{Device, LOCAL_HOST_ID};

pub(crate) struct LocalHost;

const ANDROID_UNAVAILABLE: &str = "Android SDK was not found. Install it with Android Studio or set ANDROID_HOME to your SDK directory.";
const IOS_UNAVAILABLE: &str = if cfg!(target_os = "macos") {
    "Xcode command line tools were not found."
} else {
    "iOS Simulators need macOS with Xcode."
};

impl LocalHost {
    fn unavailable<T>(&self) -> HostTask<'_, T> {
        Box::pin(async {
            Err(unavailable(
                &self.summary(),
                "This host has no device tools.",
            ))
        })
    }
}

impl DeviceHost for LocalHost {
    fn summary(&self) -> HostSummary {
        let version = |required: &str| ToolVersion {
            required_version: required.into(),
            installed_versions: Vec::new(),
            running_version: None,
        };
        HostSummary {
            id: LOCAL_HOST_ID.into(),
            label: "This machine".into(),
            kind: HostKind::Local,
            platforms: [
                (DevicePlatform::Ios, IOS_UNAVAILABLE),
                (DevicePlatform::Android, ANDROID_UNAVAILABLE),
            ]
            .into_iter()
            .map(|(platform, reason)| PlatformAvailability {
                platform,
                available: false,
                reason: Some(reason.into()),
            })
            .collect(),
            hub_installed: false,
            agent_device_installed: false,
            tools: Some(ToolVersions {
                hub: version("0.26.1"),
                agent: version("0.21.41"),
            }),
            tool_inspection_error: None,
        }
    }

    fn list(&self) -> HostTask<'_, Inventory> {
        self.unavailable()
    }

    fn boot<'a>(
        &'a self,
        _device: &'a Device,
        _workspace_root: Option<&'a str>,
    ) -> HostTask<'a, String> {
        self.unavailable()
    }

    fn shutdown<'a>(&'a self, _device: &'a str, _platform: DevicePlatform) -> HostTask<'a, ()> {
        self.unavailable()
    }

    fn detail<'a>(&'a self, _device: &'a Device) -> HostTask<'a, Detail> {
        self.unavailable()
    }

    fn action<'a>(&'a self, _device: &'a Device, _action: &'a Value) -> HostTask<'a, ()> {
        self.unavailable()
    }
}
