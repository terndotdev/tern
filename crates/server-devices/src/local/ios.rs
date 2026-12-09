//! The platform slot for the separately developed iOS host.

use serde_json::Value;

use super::{LocalPlatform, hub_error};
use crate::host::{Detail, HostTask, PlatformAvailability};
use crate::process::Processes;
use crate::{Device, DevicePlatform};

pub(super) struct Ios;

const REASON: &str = if cfg!(target_os = "macos") {
    "Xcode command line tools were not found."
} else {
    "iOS Simulators need macOS with Xcode."
};

impl Ios {
    pub fn availability(&self) -> PlatformAvailability {
        PlatformAvailability {
            platform: DevicePlatform::Ios,
            available: false,
            reason: Some(REASON.into()),
        }
    }
}

impl LocalPlatform for Ios {
    fn detail<'a>(&'a self, _commands: &'a Processes, _device: &'a Device) -> HostTask<'a, Detail> {
        Box::pin(async { Err(hub_error(REASON)) })
    }

    fn action<'a>(
        &'a self,
        _commands: &'a Processes,
        _device: &'a Device,
        _input: &'a Value,
    ) -> HostTask<'a, ()> {
        Box::pin(async { Err(hub_error(REASON)) })
    }
}
