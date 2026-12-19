//! Devices, GPUI-free: the device hub's state, the screens it streams, the
//! frames Simulator.app draws around them, the floating player, the Xcode
//! tern reads simulator art from, and mirroring another Mac app's window.
//! The device calls and streams go through the backend (`server`), and on
//! macOS the followed device's video is decoded here (`device_stream`,
//! `device_video`).
//!
//! The crate root is what the device tab and its setup show, from the server's device state:
//! whether the hub is ready, what each platform needs, the devices to list,
//! and which device a thread shows.
//!
//! Ported from `upstream/apps/web/src/components/device/DevicePanel.tsx` and
//! `DeviceSetup.tsx`.

pub mod controls;
pub mod device;
pub mod device_frame;
#[cfg(target_os = "macos")]
pub mod device_stream;
#[cfg(target_os = "macos")]
pub mod device_video;
pub mod hub;
pub mod mac_app;
pub mod mini_player;
pub mod server;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tools;
pub mod user_devices;
pub mod xcode;

use tern_protocol::device::{
    DevicePlatform, DeviceServiceState, DeviceSession, DeviceSummary, HostKind, HostStatus,
    HostStatusEntry,
};
use tern_protocol::ids::ThreadId;

/// Whether a hub can list devices yet, and whether one is on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Readiness {
    pub ready: bool,
    pub busy: bool,
}

/// `host_status` only tracks this machine. A machine without simulator tools
/// never starts its own hub, so remote hosts count too.
pub fn readiness(state: &DeviceServiceState) -> Readiness {
    let statuses = || state.host_statuses.values().map(|entry| entry.status);
    let ready =
        state.host_status == HostStatus::Ready || statuses().any(|s| s == HostStatus::Ready);
    let busy = !ready
        && std::iter::once(state.host_status)
            .chain(statuses())
            .any(|status| matches!(status, HostStatus::Installing | HostStatus::Starting));
    Readiness { ready, busy }
}

/// Whether the tab opens on the setup instead of the devices.
pub fn needs_setup(state: &DeviceServiceState) -> bool {
    !state.onboarding_completed || state.host_status == HostStatus::Disabled
}

/// The platforms whose last listing on a ready host may be missing devices.
pub fn incomplete_listings(status: Option<&HostStatusEntry>) -> Vec<DevicePlatform> {
    let Some(status) = status.filter(|status| status.status == HostStatus::Ready) else {
        return Vec::new();
    };
    [DevicePlatform::Ios, DevicePlatform::Android]
        .into_iter()
        .filter(|platform| {
            status.incomplete_platforms.contains(platform)
                || (*platform == DevicePlatform::Android && status.android_discovery_incomplete)
        })
        .collect()
}

pub fn android_discovery_uncertain(state: &DeviceServiceState) -> bool {
    state
        .host_statuses
        .values()
        .any(|status| incomplete_listings(Some(status)).contains(&DevicePlatform::Android))
}

/// What the setup says about a platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformCheck {
    /// The platform's devices can run, on this machine or on `host`.
    Ready { host: Option<String>, cloud: bool },
    /// The Android list may be missing devices.
    AndroidListUncertain,
    /// No host supports the platform: the server's reason, if it gave one.
    Unsupported(Option<String>),
    /// The listing failed, so no device shows.
    DiscoveryProblem,
    /// Xcode is there but no simulator.
    NoSimulator,
    /// The Android SDK is there but no device.
    NoAndroidDevice,
}

impl PlatformCheck {
    pub fn ready(&self) -> bool {
        matches!(self, PlatformCheck::Ready { .. })
    }
}

pub fn platform_check(state: &DeviceServiceState, platform: DevicePlatform) -> PlatformCheck {
    let has_devices = state
        .devices
        .iter()
        .any(|device| device.platform == platform);
    if platform == DevicePlatform::Android && !has_devices && android_discovery_uncertain(state) {
        return PlatformCheck::AndroidListUncertain;
    }
    let mut first_reason = None;
    let mut supporting = Vec::new();
    for host in state.all_hosts() {
        for candidate in host.platforms.iter().filter(|p| p.platform == platform) {
            if first_reason.is_none() {
                first_reason = Some(candidate.reason.clone());
            }
            if candidate.available {
                supporting.push(host);
            }
        }
    }
    if supporting.is_empty() {
        return PlatformCheck::Unsupported(first_reason.flatten());
    }
    let host_ready = |id: &str, kind: HostKind| {
        state
            .host_statuses
            .get(id)
            .is_some_and(|entry| entry.status == HostStatus::Ready)
            || (kind == HostKind::Local && state.host_status == HostStatus::Ready)
    };
    let ready_hosts: Vec<_> = supporting
        .iter()
        .filter(|host| host_ready(&host.id, host.kind))
        .collect();
    if !ready_hosts.is_empty() && !has_devices {
        let failed = ready_hosts.iter().any(|host| {
            state
                .host_statuses
                .get(&host.id)
                .is_some_and(|entry| entry.incomplete_platforms.contains(&platform))
        });
        return match (failed, platform) {
            (true, _) => PlatformCheck::DiscoveryProblem,
            (false, DevicePlatform::Ios) => PlatformCheck::NoSimulator,
            (false, DevicePlatform::Android) => PlatformCheck::NoAndroidDevice,
        };
    }
    let remote = supporting
        .iter()
        .all(|host| host.kind != HostKind::Local)
        .then(|| supporting[0]);
    PlatformCheck::Ready {
        host: remote.map(|host| host.label.clone()),
        cloud: remote.is_some_and(|host| host.kind == HostKind::Eas),
    }
}

/// A reason the server gives for a platform it cannot run, which tern can
/// say in the user's language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnownReason {
    NeedsMacos,
    NoXcrun,
    NoAndroidSdk,
    /// The SDK's folder.
    NoPlatformTools(String),
    SshUnreachable,
}

/// Reads one of the server's own reasons, from
/// `upstream/apps/server/src/device/LocalDeviceHost.ts` and
/// `SshDeviceHost.ts`. Others show as written.
pub fn known_reason(reason: &str) -> Option<KnownReason> {
    Some(match reason {
        "iOS Simulators need macOS with Xcode." => KnownReason::NeedsMacos,
        "Xcode command line tools were not found." => KnownReason::NoXcrun,
        "Cannot reach device host. Test its SSH connection in Settings." => {
            KnownReason::SshUnreachable
        }
        _ if reason.starts_with("Android SDK was not found.") => KnownReason::NoAndroidSdk,
        _ => {
            let root = reason
                .strip_prefix("Android SDK Platform-Tools are missing from ")?
                .strip_suffix(". Install them in Android Studio's SDK Manager.")?;
            KnownReason::NoPlatformTools(root.to_owned())
        }
    })
}

/// Whether this machine is set up but runs no platform, so the setup checks
/// the platforms on its first step.
pub fn local_platforms_unavailable(state: &DeviceServiceState) -> bool {
    state.hosts.iter().any(|host| {
        host.kind == HostKind::Local && !host.platforms.iter().any(|platform| platform.available)
    })
}

/// Whether agents can drive devices now.
pub fn agent_tools_ready(state: &DeviceServiceState) -> bool {
    state.agent_access_enabled
        && readiness(state).ready
        && state.all_hosts().any(|host| host.agent_device_installed)
}

/// The devices of one platform, those running first, then by name.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceGroup<'a> {
    pub platform: DevicePlatform,
    /// Whether any is a real phone, which names the group "Devices".
    pub physical: bool,
    pub devices: Vec<&'a DeviceSummary>,
}

pub fn groups(state: &DeviceServiceState) -> Vec<DeviceGroup<'_>> {
    [DevicePlatform::Ios, DevicePlatform::Android]
        .into_iter()
        .filter_map(|platform| {
            let mut devices: Vec<_> = state
                .devices
                .iter()
                .filter(|device| device.platform == platform)
                .collect();
            devices.sort_by(|a, b| {
                b.booted
                    .cmp(&a.booted)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            (!devices.is_empty()).then(|| DeviceGroup {
                platform,
                physical: devices.iter().any(|device| device.physical),
                devices,
            })
        })
        .collect()
}

/// The running simulators and emulators, which Stop All turns off.
pub fn stoppable(state: &DeviceServiceState) -> Vec<&DeviceSummary> {
    state
        .devices
        .iter()
        .filter(|device| device.booted && !device.physical)
        .collect()
}

/// Whether to say there are no Android virtual devices: the SDK is there,
/// the listing is whole, and still none was found.
pub fn no_android_devices(state: &DeviceServiceState) -> bool {
    readiness(state).ready
        && !android_discovery_uncertain(state)
        && !state
            .devices
            .iter()
            .any(|device| device.platform == DevicePlatform::Android)
        && !state.all_hosts().any(|host| {
            host.platforms
                .iter()
                .any(|p| p.platform == DevicePlatform::Android && !p.available)
        })
}

/// A ready host's warning about its last listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub host_id: String,
    pub label: String,
    pub detail: String,
    /// The platforms the listing may have missed devices of.
    pub incomplete: Vec<DevicePlatform>,
}

pub fn diagnostics(state: &DeviceServiceState) -> Vec<Diagnostic> {
    state
        .all_hosts()
        .filter_map(|host| {
            let status = state.host_statuses.get(&host.id);
            let detail = status.and_then(|s| s.detail.clone()).or_else(|| {
                (host.kind == HostKind::Local)
                    .then(|| state.host_status_detail.clone())
                    .flatten()
            })?;
            let ready = status.map_or(state.host_status, |s| s.status) == HostStatus::Ready;
            ready.then(|| Diagnostic {
                host_id: host.id.clone(),
                label: host.label.clone(),
                detail,
                incomplete: incomplete_listings(status),
            })
        })
        .collect()
}

/// What the server says of the host `host_id`, which the device's tools
/// show, as upstream's `DevicePanel` finds it.
pub fn host_diagnostics(state: &DeviceServiceState, host_id: &str) -> Option<String> {
    diagnostics(state)
        .into_iter()
        .find(|diagnostic| diagnostic.host_id == host_id)
        .map(|diagnostic| diagnostic.detail)
}

/// A device on a host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceKey {
    pub host_id: String,
    pub device_id: String,
}

impl DeviceKey {
    pub fn of(device: &DeviceSummary) -> Self {
        Self {
            host_id: device.host_id.clone(),
            device_id: device.id.clone(),
        }
    }

    pub fn of_session(session: &DeviceSession) -> Self {
        Self {
            host_id: session.host_id.clone(),
            device_id: session.device_id.clone(),
        }
    }
}

/// The device `thread` shows: the one the user picked there while it stays
/// open, else the first the thread has open.
pub fn shown_session<'a>(
    state: &'a DeviceServiceState,
    thread: &ThreadId,
    picked: Option<&DeviceKey>,
) -> Option<&'a DeviceSession> {
    let mut sessions = state
        .sessions
        .iter()
        .filter(|session| &session.thread_id == thread);
    let first = sessions.clone().next();
    picked
        .and_then(|picked| sessions.find(|session| DeviceKey::of_session(session) == *picked))
        .or(first)
}

#[cfg(test)]
mod tests {
    use tern_protocol::device::{DeviceHostSummary, PlatformAvailability};
    use tern_protocol::rpc::{ServerMessage, decode_frame};

    use super::*;

    /// The device states a scratch upstream server streamed while it was set
    /// up: off, installing and starting the hub, ready, then agent access.
    fn recorded(fixture: &str) -> Vec<DeviceServiceState> {
        fixture
            .lines()
            .filter(|line| line.starts_with(r#"{"dir":"server""#))
            .flat_map(|line| {
                let line: serde_json::Value = serde_json::from_str(line).expect("a line");
                decode_frame(line["frame"].as_str().expect("a frame")).expect("the frame decodes")
            })
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                _ => Vec::new(),
            })
            .map(|value| serde_json::from_value(value).expect("the state decodes"))
            .collect()
    }

    fn setup() -> Vec<DeviceServiceState> {
        recorded(include_str!(
            "../../protocol/tests/fixtures/device-setup.jsonl"
        ))
    }

    #[test]
    fn setup_waits_for_the_hub_then_finishes() {
        let states = setup();
        let steps: Vec<(bool, bool, bool)> = states
            .iter()
            .map(|state| {
                let Readiness { ready, busy } = readiness(state);
                (needs_setup(state), ready, busy)
            })
            .collect();
        // Off, turned on, installing, starting, then ready.
        assert_eq!(steps[0], (true, false, false));
        assert!(steps.contains(&(true, false, true)));
        assert!(steps.contains(&(true, true, false)));
        // Done once the setup is marked complete.
        assert_eq!(steps.last(), Some(&(false, true, false)));
    }

    #[test]
    fn agent_tools_are_ready_once_installed_and_allowed() {
        let states = setup();
        assert!(!agent_tools_ready(&states[0]));
        assert!(agent_tools_ready(states.last().expect("a state")));
    }

    #[test]
    fn a_mac_without_the_android_sdk_keeps_ios_and_says_why() {
        let ready = setup().pop().expect("a state");
        assert_eq!(
            platform_check(&ready, DevicePlatform::Ios),
            PlatformCheck::Ready {
                host: None,
                cloud: false
            }
        );
        let PlatformCheck::Unsupported(Some(reason)) =
            platform_check(&ready, DevicePlatform::Android)
        else {
            panic!("expected the server's reason");
        };
        assert_eq!(known_reason(&reason), Some(KnownReason::NoAndroidSdk));
        assert_eq!(
            known_reason(
                "Android SDK Platform-Tools are missing from /sdk. Install them in Android Studio's SDK Manager."
            ),
            Some(KnownReason::NoPlatformTools("/sdk".into()))
        );
        assert_eq!(known_reason("Something new."), None);
        // Android is missing, not empty, so no hint to make a device.
        assert!(!no_android_devices(&ready));
        assert!(!groups(&ready).is_empty());
    }

    fn host(id: &str, kind: HostKind, android: bool) -> DeviceHostSummary {
        DeviceHostSummary {
            id: id.into(),
            label: format!("{id} host"),
            kind,
            platforms: vec![
                PlatformAvailability {
                    platform: DevicePlatform::Ios,
                    available: true,
                    reason: None,
                },
                PlatformAvailability {
                    platform: DevicePlatform::Android,
                    available: android,
                    reason: None,
                },
            ],
            tool_inspection_error: None,
            hub_installed: true,
            agent_device_installed: false,
        }
    }

    fn device(name: &str, platform: DevicePlatform, booted: bool) -> DeviceSummary {
        DeviceSummary {
            host_id: "local".into(),
            id: name.into(),
            platform,
            name: name.into(),
            version: String::new(),
            booted,
            physical: false,
        }
    }

    fn ready_status(incomplete: Vec<DevicePlatform>) -> HostStatusEntry {
        HostStatusEntry {
            status: HostStatus::Ready,
            detail: Some("adb failed".into()),
            android_discovery_incomplete: false,
            incomplete_platforms: incomplete,
        }
    }

    fn state(hosts: Vec<DeviceHostSummary>, devices: Vec<DeviceSummary>) -> DeviceServiceState {
        DeviceServiceState {
            host_status: HostStatus::Ready,
            onboarding_completed: true,
            hosts,
            devices,
            ..DeviceServiceState::default()
        }
    }

    #[test]
    fn a_ready_sdk_without_devices_says_what_to_make() {
        let mut empty = state(vec![host("local", HostKind::Local, true)], Vec::new());
        assert_eq!(
            platform_check(&empty, DevicePlatform::Ios),
            PlatformCheck::NoSimulator
        );
        assert_eq!(
            platform_check(&empty, DevicePlatform::Android),
            PlatformCheck::NoAndroidDevice
        );
        assert!(no_android_devices(&empty));
        // A listing that failed is not an empty one.
        empty
            .host_statuses
            .insert("local".into(), ready_status(vec![DevicePlatform::Ios]));
        assert_eq!(
            platform_check(&empty, DevicePlatform::Ios),
            PlatformCheck::DiscoveryProblem
        );
        empty
            .host_statuses
            .insert("local".into(), ready_status(vec![DevicePlatform::Android]));
        assert_eq!(
            platform_check(&empty, DevicePlatform::Android),
            PlatformCheck::AndroidListUncertain
        );
        assert!(!no_android_devices(&empty));
        let warned = diagnostics(&empty);
        assert_eq!(warned.len(), 1);
        assert_eq!(warned[0].incomplete, [DevicePlatform::Android]);
    }

    #[test]
    fn a_platform_only_a_remote_host_runs_names_it() {
        let mut remote = state(
            vec![
                host("local", HostKind::Local, false),
                host("mini", HostKind::Ssh, true),
            ],
            vec![device("Pixel", DevicePlatform::Android, false)],
        );
        assert_eq!(
            platform_check(&remote, DevicePlatform::Android),
            PlatformCheck::Ready {
                host: Some("mini host".into()),
                cloud: false
            }
        );
        remote.hosts[1].kind = HostKind::Eas;
        assert!(matches!(
            platform_check(&remote, DevicePlatform::Android),
            PlatformCheck::Ready { cloud: true, .. }
        ));
        // This machine runs iOS itself.
        assert_eq!(
            platform_check(&remote, DevicePlatform::Ios),
            PlatformCheck::NoSimulator
        );
    }

    #[test]
    fn running_devices_list_first() {
        let listed = state(
            vec![host("local", HostKind::Local, true)],
            vec![
                device("b", DevicePlatform::Ios, false),
                device("Pixel", DevicePlatform::Android, false),
                device("c", DevicePlatform::Ios, true),
                device("a", DevicePlatform::Ios, false),
            ],
        );
        let groups = groups(&listed);
        let names: Vec<Vec<&str>> = groups
            .iter()
            .map(|group| group.devices.iter().map(|d| d.name.as_str()).collect())
            .collect();
        assert_eq!(names, [vec!["c", "a", "b"], vec!["Pixel"]]);
        assert_eq!(groups[1].platform, DevicePlatform::Android);
        assert_eq!(stoppable(&listed).len(), 1);
    }

    #[test]
    fn a_thread_shows_the_device_the_user_picked() {
        let thread = ThreadId("t".into());
        let session = |device: &str| DeviceSession {
            thread_id: thread.clone(),
            host_id: "local".into(),
            device_id: device.into(),
            platform: DevicePlatform::Ios,
        };
        let open = DeviceServiceState {
            sessions: vec![session("agent's"), session("user's")],
            ..DeviceServiceState::default()
        };
        let shown = |picked: Option<&str>| {
            let picked = picked.map(|device| DeviceKey {
                host_id: "local".into(),
                device_id: device.into(),
            });
            shown_session(&open, &thread, picked.as_ref()).map(|s| s.device_id.as_str())
        };
        assert_eq!(shown(None), Some("agent's"));
        assert_eq!(shown(Some("user's")), Some("user's"));
        // A pick the thread closed since falls back to what stays open.
        assert_eq!(shown(Some("closed")), Some("agent's"));
        assert_eq!(shown_session(&open, &ThreadId("other".into()), None), None);
    }
}
