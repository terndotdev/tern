//! Simulators and emulators a server drives, and the hub that streams them.
//!
//! Ported from `upstream/packages/contracts/src/device.ts`. Only the fields
//! tern reads are here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::ThreadId;

/// Streams the server's [`DeviceServiceState`] as it changes. Takes `{}`.
pub const SUBSCRIBE_DEVICE_STATE: &str = "subscribeDeviceState";
/// Takes a [`DeviceConfigureInput`] and answers the new
/// [`DeviceServiceState`]: turns the hub or agent access on or off, or marks
/// the setup done.
pub const DEVICE_CONFIGURE: &str = "device.configure";
/// Takes a [`DeviceListInput`]: lists the devices again and answers the new
/// [`DeviceServiceState`].
pub const DEVICE_LIST: &str = "device.list";
/// Takes a [`DeviceOpenInput`]: boots the device if it is off and ties it to a
/// thread. Answers the [`DeviceSession`].
pub const DEVICE_OPEN: &str = "device.open";
/// Takes a [`DeviceCloseInput`].
pub const DEVICE_CLOSE: &str = "device.close";
/// Takes a [`DeviceShutdownInput`]: turns a simulator or emulator off.
pub const DEVICE_SHUTDOWN: &str = "device.shutdown";
/// Takes a [`DeviceDetailInput`] and answers the device's [`DeviceDetail`]:
/// its settings, read on the machine it runs on.
pub const DEVICE_DETAIL: &str = "device.detail";
/// Takes a [`DeviceActionInput`]: changes a setting of the device, and
/// answers its [`DeviceDetail`] after.
pub const DEVICE_ACTION: &str = "device.action";

/// The host every server has: the machine it runs on.
pub const LOCAL_HOST_ID: &str = "local";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DevicePlatform {
    Ios,
    Android,
}

impl DevicePlatform {
    /// Its name as people write it.
    pub fn name(self) -> &'static str {
        match self {
            DevicePlatform::Ios => "iOS",
            DevicePlatform::Android => "Android",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceServiceState {
    /// The hub of this machine. Remote hosts have theirs in `host_statuses`.
    #[serde(default)]
    pub host_status: HostStatus,
    #[serde(default)]
    pub host_status_detail: Option<String>,
    #[serde(default)]
    pub host_statuses: BTreeMap<String, HostStatusEntry>,
    /// This machine and its SSH hosts.
    #[serde(default)]
    pub hosts: Vec<DeviceHostSummary>,
    /// Cloud hosts travel apart, so older clients still read `hosts`.
    #[serde(default)]
    pub eas_hosts: Vec<DeviceHostSummary>,
    #[serde(default)]
    pub simlock_hosts: Vec<DeviceHostSummary>,
    #[serde(default)]
    pub devices: Vec<DeviceSummary>,
    /// Which thread has which device open.
    #[serde(default)]
    pub sessions: Vec<DeviceSession>,
    /// Devices starting for a thread. A server with none sends `null`.
    #[serde(default, deserialize_with = "null_as_empty")]
    pub booting_devices: Vec<BootingDevice>,
    #[serde(default)]
    pub onboarding_completed: bool,
    #[serde(default)]
    pub agent_access_enabled: bool,
    /// Where the server serves the hub, such as `/api/device-hub`.
    #[serde(default)]
    pub hub_base_path: Option<String>,
}

impl DeviceServiceState {
    /// Every host, whatever list it came in.
    pub fn all_hosts(&self) -> impl Iterator<Item = &DeviceHostSummary> {
        self.hosts
            .iter()
            .chain(&self.eas_hosts)
            .chain(&self.simlock_hosts)
    }

    pub fn host(&self, id: &str) -> Option<&DeviceHostSummary> {
        self.all_hosts().find(|host| host.id == id)
    }
}

fn null_as_empty<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

/// Where a host's hub is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostStatus {
    /// Device support is turned off.
    #[default]
    Disabled,
    Idle,
    Installing,
    Starting,
    Ready,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStatusEntry {
    pub status: HostStatus,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub android_discovery_incomplete: bool,
    /// Platforms whose last listing may be missing devices.
    #[serde(default)]
    pub incomplete_platforms: Vec<DevicePlatform>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostKind {
    Local,
    Ssh,
    /// Expo's cloud simulators.
    Eas,
    Simlock,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceHostSummary {
    pub id: String,
    /// The name the user gave it, or "This machine".
    pub label: String,
    pub kind: HostKind,
    #[serde(default)]
    pub platforms: Vec<PlatformAvailability>,
    /// Why the host's tool versions could not be read.
    #[serde(default)]
    pub tool_inspection_error: Option<String>,
    #[serde(default)]
    pub hub_installed: bool,
    #[serde(default)]
    pub agent_device_installed: bool,
}

/// Whether a host can run a platform's devices, and why not.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformAvailability {
    pub platform: DevicePlatform,
    pub available: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummary {
    pub host_id: String,
    pub id: String,
    pub platform: DevicePlatform,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub booted: bool,
    /// A real phone rather than a simulator or emulator.
    #[serde(default)]
    pub physical: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootingDevice {
    pub host_id: String,
    pub id: String,
    pub platform: DevicePlatform,
    pub name: String,
    pub thread_id: ThreadId,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSession {
    pub thread_id: ThreadId,
    pub host_id: String,
    pub device_id: String,
    pub platform: DevicePlatform,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceConfigureInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_access_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub onboarding_completed: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceListInput {
    /// Lists this host again even when its last try failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_host_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceOpenInput {
    pub thread_id: ThreadId,
    pub host_id: String,
    pub device_id: String,
    pub platform: DevicePlatform,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCloseInput {
    pub host_id: String,
    pub thread_id: ThreadId,
    pub device_id: String,
    /// Also turns the simulator or emulator off. The server takes it as
    /// `false` when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shutdown: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceShutdownInput {
    pub host_id: String,
    pub device_id: String,
    pub platform: DevicePlatform,
}

/// Whether a device shows its light or dark look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceAppearance {
    Light,
    Dark,
}

/// The device's text size setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceTextSize {
    Small,
    Default,
    Large,
    ExtraLarge,
}

/// The keyboard an iOS simulator takes text from. This is tern's own:
/// upstream has no such setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKeyboard {
    /// The computer's own. iOS keeps its keyboard off the screen.
    Hardware,
    /// The one iOS shows on the screen while a field has the focus.
    Software,
}

/// Which way a device is asked to face.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceOrientation {
    Portrait,
    LandscapeLeft,
    PortraitUpsideDown,
    LandscapeRight,
}

/// The look of an iOS 26 simulator's Liquid Glass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LiquidGlass {
    Clear,
    Tinted,
}

/// A simulator's color filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceColorFilter {
    None,
    Grayscale,
    RedGreen,
    GreenRed,
    BlueYellow,
}

/// A device's settings, each left out when its host cannot read it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSettings {
    #[serde(default)]
    pub appearance: Option<DeviceAppearance>,
    #[serde(default)]
    pub text_size: Option<DeviceTextSize>,
    /// An emulator, a hub that cannot switch it and an older server have none.
    #[serde(default)]
    pub keyboard: Option<DeviceKeyboard>,
    #[serde(default)]
    pub reduce_motion: Option<bool>,
    #[serde(default)]
    pub increase_contrast: Option<bool>,
    #[serde(default)]
    pub reduce_transparency: Option<bool>,
    #[serde(default)]
    pub show_borders: Option<bool>,
    #[serde(default)]
    pub voice_over: Option<bool>,
    #[serde(default)]
    pub liquid_glass: Option<LiquidGlass>,
    #[serde(default)]
    pub color_filter: Option<DeviceColorFilter>,
    #[serde(default)]
    pub network_enabled: Option<bool>,
    /// Which way an emulator faces, which an app that keeps to one way does not show. A
    /// simulator's comes with its screen, and an older server says none.
    #[serde(default)]
    pub orientation: Option<DeviceOrientation>,
}

/// The app in front on a device, as its host reads it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DeviceForegroundApp {
    /// Its bundle ID, or an Android app's package name.
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDetail {
    pub host_id: String,
    pub device_id: String,
    #[serde(default)]
    pub settings: DeviceSettings,
    #[serde(default)]
    pub foreground_app: Option<DeviceForegroundApp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDetailInput {
    pub host_id: String,
    pub device_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceActionInput {
    pub host_id: String,
    pub device_id: String,
    #[serde(flatten)]
    pub action: DeviceAction,
}

/// A setting of a device that is on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceToggle {
    ReduceMotion,
    IncreaseContrast,
    ReduceTransparency,
    ShowBorders,
    VoiceOver,
    NetworkEnabled,
}

/// What an app may use on a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DevicePermission {
    Camera,
    Microphone,
    Photos,
    Contacts,
    Calendar,
    Reminders,
    Location,
    Notifications,
    Motion,
    MediaLibrary,
    #[serde(rename = "faceid")]
    FaceId,
}

/// Whether an app gets a permission, loses it, or is asked again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionDecision {
    Grant,
    Revoke,
    Reset,
}

/// A change to a device's settings, or something it is asked to do. Only
/// the ones tern sends are here.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DeviceAction {
    SetAppearance {
        value: DeviceAppearance,
    },
    SetTextSize {
        value: DeviceTextSize,
    },
    SetKeyboard {
        value: DeviceKeyboard,
    },
    /// Has an iOS simulator type in the language `value`, such as `ko`, when it
    /// has a keyboard for it. The answer comes as soon as it does, without the
    /// device's settings. A server from before it refuses it.
    SetKeyboardLanguage {
        value: String,
    },
    SetToggle {
        setting: DeviceToggle,
        value: bool,
    },
    SetLiquidGlass {
        value: LiquidGlass,
    },
    SetColorFilter {
        value: DeviceColorFilter,
    },
    SetOrientation {
        value: DeviceOrientation,
    },
    SetLocation {
        latitude: f64,
        longitude: f64,
    },
    ClearLocation,
    SetPermission {
        app_id: String,
        permission: DevicePermission,
        decision: PermissionDecision,
    },
    OpenUrl {
        url: String,
    },
    LaunchApp {
        app_id: String,
    },
    TerminateApp {
        app_id: String,
    },
    /// Sends a push notification with `payload` as its alert text.
    SendPush {
        app_id: String,
        payload: String,
    },
}

/// Why a device call failed, as the server's tagged errors say.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "_tag")]
pub enum DeviceError {
    #[serde(rename_all = "camelCase")]
    DeviceHostUnavailableError {
        host_id: String,
        #[serde(default)]
        host_label: Option<String>,
        reason: String,
    },
    DevicePlatformUnavailableError {
        platform: DevicePlatform,
        reason: String,
    },
    #[serde(rename_all = "camelCase")]
    DeviceNotFoundError { device_id: String },
    #[serde(rename_all = "camelCase")]
    DeviceBootError {
        device_id: String,
        reason: BootFailure,
        #[serde(default)]
        diagnostics: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    DeviceOperationError {
        operation: String,
        reason: OperationFailure,
        #[serde(default)]
        exit_code: Option<i64>,
    },
    DeviceActionUnavailableError {
        operation: String,
        platform: DevicePlatform,
        reason: ActionUnavailable,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootFailure {
    DiskSpace,
    Timeout,
    LaunchFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationFailure {
    CommandFailed,
    RequestFailed,
    InvalidPayload,
    SettingsFailed,
    HubRejected,
    PackageManagerMissing,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionUnavailable {
    Unsupported,
    HelperMissing,
}

/// The first whole PNG in `bytes`. An emulator's screenshot can come with
/// warnings printed around it, such as a foldable's for its screens.
pub fn extract_png(bytes: &[u8]) -> Option<&[u8]> {
    const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    let start = bytes
        .windows(SIGNATURE.len())
        .position(|window| window == SIGNATURE)?;
    let mut chunk = start + SIGNATURE.len();
    while chunk + 12 <= bytes.len() {
        let length = u32::from_be_bytes(bytes[chunk..chunk + 4].try_into().ok()?) as usize;
        let end = chunk.checked_add(12)?.checked_add(length)?;
        if end > bytes.len() {
            return None;
        }
        if &bytes[chunk + 4..chunk + 8] == b"IEND" {
            return Some(&bytes[start..end]);
        }
        chunk = end;
    }
    None
}
