//! Fakes of the server's devices, for tests and examples that run without
//! a server. Behind the `testing` feature.

use std::hash::Hash;

use tern_protocol::device::DeviceServiceState;

use crate::DeviceKey;
use crate::apart::Screens;
use crate::mini_player::Source;

/// The running iPhone of [`device_state`].
pub fn floating_device() -> DeviceKey {
    DeviceKey {
        host_id: "local".into(),
        device_id: "iphone-17-pro".into(),
    }
}

/// What shows apart from the panels: `thread` floats [`floating_device`]
/// in the default place.
pub fn screens<K: Eq + Hash, S: Eq + Hash>(thread: K) -> Screens<K, S> {
    let mut screens = Screens::none();
    (screens.cards).open(thread, Source::Device(floating_device()));
    screens
}

/// A server whose hub is ready on this machine, with iOS simulators and
/// Android emulators to start, one of each running and one phone.
pub fn device_state() -> DeviceServiceState {
    use tern_protocol::device::{
        DeviceHostSummary,
        DevicePlatform::{Android, Ios},
        DeviceSummary, HostKind, HostStatus, PlatformAvailability,
    };
    let device = |id: &str, platform, name: &str, version: &str, booted| DeviceSummary {
        host_id: "local".into(),
        id: id.into(),
        platform,
        name: name.into(),
        version: version.into(),
        booted,
        physical: false,
    };
    DeviceServiceState {
        host_status: HostStatus::Ready,
        host_status_detail: None,
        host_statuses: Default::default(),
        hosts: vec![DeviceHostSummary {
            id: "local".into(),
            label: "This machine".into(),
            kind: HostKind::Local,
            platforms: [Ios, Android]
                .map(|platform| PlatformAvailability {
                    platform,
                    available: true,
                    reason: None,
                })
                .into(),
            tool_inspection_error: None,
            hub_installed: true,
            agent_device_installed: true,
        }],
        devices: vec![
            device("iphone-17-pro", Ios, "iPhone 17 Pro", "26.1", true),
            device("iphone-air", Ios, "iPhone Air", "26.1", false),
            device("ipad-pro-13", Ios, "iPad Pro 13-inch (M5)", "26.1", false),
            device("pixel-9-api-36", Android, "Pixel 9 API 36", "16", false),
            device(
                "medium-phone-api-35",
                Android,
                "Medium Phone API 35",
                "15",
                true,
            ),
            DeviceSummary {
                physical: true,
                ..device("pixel-8", Android, "Pixel 8", "15", true)
            },
        ],
        eas_hosts: vec![],
        simlock_hosts: vec![],
        sessions: vec![],
        booting_devices: vec![],
        onboarding_completed: true,
        agent_access_enabled: true,
        hub_base_path: Some("/api/device-hub".into()),
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn the_fake_state_is_ready_with_devices_of_both_platforms() {
        let state = super::device_state();
        assert!(crate::readiness(&state).ready);
        assert!(!crate::needs_setup(&state));
        assert_eq!(state.devices.len(), 6);
    }
}

/// Small states of a server, for this crate's own tests.
#[cfg(test)]
pub(crate) mod fakes {
    use tern_protocol::device::{DevicePlatform, DeviceServiceState, DeviceSession, DeviceSummary};
    use tern_protocol::ids::ThreadId;

    use crate::DeviceKey;

    pub fn key(id: &str) -> DeviceKey {
        DeviceKey {
            host_id: "local".into(),
            device_id: id.into(),
        }
    }

    pub fn thread() -> ThreadId {
        ThreadId("thread".into())
    }

    /// A server that lists `devices`, as pairs of an id and a name, and has those
    /// of the ids in `open` open on the thread.
    pub fn state(
        platform: DevicePlatform,
        devices: &[(&str, &str)],
        open: &[&str],
    ) -> DeviceServiceState {
        DeviceServiceState {
            devices: devices
                .iter()
                .map(|(id, name)| DeviceSummary {
                    host_id: "local".into(),
                    id: (*id).into(),
                    platform,
                    name: (*name).into(),
                    version: String::new(),
                    booted: open.contains(id),
                    physical: false,
                })
                .collect(),
            sessions: open
                .iter()
                .map(|id| DeviceSession {
                    thread_id: thread(),
                    host_id: "local".into(),
                    device_id: (*id).into(),
                    platform,
                })
                .collect(),
            ..DeviceServiceState::default()
        }
    }
}
