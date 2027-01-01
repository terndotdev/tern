//! The device's tools beside its screen: which of them a device's platform
//! has, which take input now, and what their fields come to.
//!
//! Ported from `upstream/apps/web/src/components/device/DeviceToolsPanel.tsx`
//! and `useDeviceControls.ts`.

use tern_protocol::device::{
    DeviceAction, DeviceColorFilter, DeviceDetail, DeviceError, DeviceOrientation,
    DevicePermission, DevicePlatform, DeviceSettings, DeviceTextSize, DeviceToggle,
    OperationFailure,
};

use crate::call_error::DeviceCallError;

/// The text sizes the panel offers, in its order.
pub const TEXT_SIZES: [DeviceTextSize; 4] = [
    DeviceTextSize::Small,
    DeviceTextSize::Default,
    DeviceTextSize::Large,
    DeviceTextSize::ExtraLarge,
];

/// A simulator's color filters, in the panel's order.
pub const COLOR_FILTERS: [DeviceColorFilter; 5] = [
    DeviceColorFilter::None,
    DeviceColorFilter::Grayscale,
    DeviceColorFilter::RedGreen,
    DeviceColorFilter::GreenRed,
    DeviceColorFilter::BlueYellow,
];

/// The ways an emulator can be turned to, in the panel's order.
pub const ORIENTATIONS: [DeviceOrientation; 4] = [
    DeviceOrientation::Portrait,
    DeviceOrientation::LandscapeLeft,
    DeviceOrientation::PortraitUpsideDown,
    DeviceOrientation::LandscapeRight,
];

const IOS_PERMISSIONS: [DevicePermission; 11] = [
    DevicePermission::Camera,
    DevicePermission::Microphone,
    DevicePermission::Photos,
    DevicePermission::Contacts,
    DevicePermission::Calendar,
    DevicePermission::Reminders,
    DevicePermission::Location,
    DevicePermission::Notifications,
    DevicePermission::Motion,
    DevicePermission::MediaLibrary,
    DevicePermission::FaceId,
];

/// An emulator's permissions. Upstream names `Motion` "Physical activity"
/// on Android.
const ANDROID_PERMISSIONS: [DevicePermission; 8] = [
    DevicePermission::Camera,
    DevicePermission::Microphone,
    DevicePermission::Photos,
    DevicePermission::Contacts,
    DevicePermission::Calendar,
    DevicePermission::Location,
    DevicePermission::Notifications,
    DevicePermission::Motion,
];

/// The permission the panel starts on.
pub const DEFAULT_PERMISSION: DevicePermission = DevicePermission::Camera;

/// A city the location can be set to at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum City {
    SanFrancisco,
    NewYork,
    London,
    Stockholm,
    Tokyo,
}

impl City {
    pub const ALL: [City; 5] = [
        City::SanFrancisco,
        City::NewYork,
        City::London,
        City::Stockholm,
        City::Tokyo,
    ];

    /// Its latitude and longitude.
    pub fn coordinates(self) -> (f64, f64) {
        match self {
            City::SanFrancisco => (37.7749, -122.4194),
            City::NewYork => (40.7128, -74.006),
            City::London => (51.5074, -0.1278),
            City::Stockholm => (59.3293, 18.0686),
            City::Tokyo => (35.6762, 139.6503),
        }
    }
}

/// A latitude and a longitude as the location fields show them, as
/// JavaScript's `String` writes a number.
pub fn coordinate_text(value: f64) -> String {
    format!("{value}")
}

/// The latitude and longitude typed into the location fields, when both
/// are numbers on the globe.
pub fn parse_location(latitude: &str, longitude: &str) -> Option<(f64, f64)> {
    let number = |text: &str| -> Option<f64> {
        let text = text.trim();
        // Rust reads "inf" and "NaN" as numbers; neither is on the globe.
        let value: f64 = text.parse().ok()?;
        value.is_finite().then_some(value)
    };
    let latitude = number(latitude)?;
    let longitude = number(longitude)?;
    (latitude.abs() <= 90. && longitude.abs() <= 180.).then_some((latitude, longitude))
}

/// The app a permission is decided for: the one typed, else the app in
/// front.
pub fn permission_app(typed: &str, foreground: Option<&str>) -> Option<String> {
    let typed = typed.trim();
    let app = if typed.is_empty() {
        foreground.unwrap_or_default()
    } else {
        typed
    };
    (!app.is_empty()).then(|| app.to_owned())
}

/// What a field and its button send: the text trimmed, when there is any.
pub fn submitted(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The app in front: the hub's word once it gave one, else the device's
/// settings read. `hub` is `None` until the hub said, and `Some(None)` once
/// it said no app is in front.
pub fn foreground_app<'a>(
    hub: Option<Option<&'a str>>,
    detail: Option<&'a DeviceDetail>,
) -> Option<&'a str> {
    match hub {
        Some(app) => app,
        None => detail
            .and_then(|detail| detail.foreground_app.as_ref())
            .map(|app| app.id.as_str()),
    }
}

/// The hub's word on the app in front once Home was pressed. A
/// simulator's hub never says an app left the front, so no app is, until
/// it names the next one. An emulator's app comes with its settings and
/// stands.
pub fn foreground_after_home(
    platform: DevicePlatform,
    hub: Option<Option<String>>,
) -> Option<Option<String>> {
    match platform {
        DevicePlatform::Ios => Some(None),
        DevicePlatform::Android => hub,
    }
}

/// The hub's word on the app in front once the device terminated
/// `terminated`. When it was the app in front, none is, as the hub never
/// says an app left. Any other word stands: another app is still in front,
/// and an emulator's app comes with the settings the action read.
pub fn foreground_after_terminate(
    hub: Option<Option<String>>,
    terminated: &str,
) -> Option<Option<String>> {
    match hub {
        Some(Some(app)) if app == terminated => Some(None),
        hub => hub,
    }
}

/// Relaunch of the app in front: the device terminates it, then launches
/// it again, so that it starts anew rather than only coming to the front.
/// The app is taken when Relaunch starts, before Terminate clears the app
/// in front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relaunch {
    app: String,
    terminated: bool,
}

impl Relaunch {
    pub fn new(app: impl Into<String>) -> Self {
        Self {
            app: app.into(),
            terminated: false,
        }
    }

    /// The first step: terminating the app.
    pub fn terminate(&self) -> DeviceAction {
        DeviceAction::TerminateApp {
            app_id: self.app.clone(),
        }
    }

    /// Takes the device's answer to Terminate, and gives the launch that
    /// follows, or `None` when Relaunch ends there with Terminate's error.
    ///
    /// A Terminate whose command ran and failed still goes on: a simulator
    /// refuses to terminate an app that is no longer running, which the
    /// launch then starts. Any other failure, such as a host or device that
    /// is gone, would fail the launch the same way.
    pub fn after_terminate(
        &mut self,
        answer: Result<(), &DeviceCallError>,
    ) -> Option<DeviceAction> {
        self.terminated = answer.is_ok();
        let goes_on = match answer {
            Ok(()) => true,
            Err(DeviceCallError::Device(DeviceError::DeviceOperationError { reason, .. })) => {
                *reason == OperationFailure::CommandFailed
            }
            Err(_) => false,
        };
        goes_on.then(|| DeviceAction::LaunchApp {
            app_id: self.app.clone(),
        })
    }

    /// The hub's word on the app in front once Relaunch ended, `launched`
    /// or not. The word stands while Relaunch runs, as the app comes back
    /// to the front, and once it launched or was never terminated. Only an
    /// app the device terminated and then could not launch has left the
    /// front, as after Terminate.
    pub fn foreground_after(
        &self,
        hub: Option<Option<String>>,
        launched: bool,
    ) -> Option<Option<String>> {
        if self.terminated && !launched {
            foreground_after_terminate(hub, &self.app)
        } else {
            hub
        }
    }
}

/// What the tools panel reads to lay out its tools.
#[derive(Debug, Clone)]
pub struct ToolsInput<'a> {
    pub platform: DevicePlatform,
    /// The device's settings, once read from its host.
    pub settings: Option<&'a DeviceSettings>,
    /// Whether a change is on its way.
    pub pending: bool,
    /// The app in front, if any.
    pub foreground: Option<&'a str>,
}

/// A switch: whether it shows on, and whether it takes a press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switch {
    pub setting: DeviceToggle,
    pub on: bool,
    pub enabled: bool,
}

/// The panel's tools for a device, and which take input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tools {
    /// Whether the device's controls take input: its settings were read and
    /// no change is on its way.
    pub enabled: bool,
    pub simulator: bool,
    /// Liquid Glass, on a simulator, and whether its host read it.
    pub liquid_glass: Option<bool>,
    /// A simulator has color filters; an emulator turns instead.
    pub color_filter: bool,
    pub orientation: bool,
    /// The switches, in order.
    pub switches: Vec<Switch>,
    /// Only a simulator's location can be cleared.
    pub clear_location: bool,
    pub permissions: &'static [DevicePermission],
    /// Only a simulator's permissions can be reset.
    pub reset_permission: bool,
    /// Push notifications go to a simulator's app in front: `None` on an
    /// emulator, else whether one can go now.
    pub push: Option<bool>,
    /// Only a simulator's hub keeps an event log.
    pub event_log: bool,
}

impl ToolsInput<'_> {
    pub fn tools(&self) -> Tools {
        let simulator = self.platform == DevicePlatform::Ios;
        let enabled = !self.pending && self.settings.is_some();
        let toggles: &[DeviceToggle] = if simulator {
            &[
                DeviceToggle::ReduceMotion,
                DeviceToggle::IncreaseContrast,
                DeviceToggle::ReduceTransparency,
                DeviceToggle::ShowBorders,
                DeviceToggle::VoiceOver,
            ]
        } else {
            &[DeviceToggle::ReduceMotion, DeviceToggle::NetworkEnabled]
        };
        let switches = toggles
            .iter()
            .map(|&setting| {
                let value = self
                    .settings
                    .and_then(|settings| toggle_value(settings, setting));
                Switch {
                    setting,
                    on: value.unwrap_or(false),
                    // A setting its host could not read stays off.
                    enabled: enabled && value.is_some(),
                }
            })
            .collect();
        Tools {
            enabled,
            simulator,
            liquid_glass: simulator.then(|| {
                enabled
                    && self
                        .settings
                        .is_some_and(|settings| settings.liquid_glass.is_some())
            }),
            color_filter: simulator,
            orientation: !simulator,
            switches,
            clear_location: simulator,
            permissions: if simulator {
                &IOS_PERMISSIONS
            } else {
                &ANDROID_PERMISSIONS
            },
            reset_permission: simulator,
            push: simulator.then(|| enabled && self.foreground.is_some()),
            event_log: simulator,
        }
    }
}

/// A switch's setting as the host read it.
pub fn toggle_value(settings: &DeviceSettings, toggle: DeviceToggle) -> Option<bool> {
    match toggle {
        DeviceToggle::ReduceMotion => settings.reduce_motion,
        DeviceToggle::IncreaseContrast => settings.increase_contrast,
        DeviceToggle::ReduceTransparency => settings.reduce_transparency,
        DeviceToggle::ShowBorders => settings.show_borders,
        DeviceToggle::VoiceOver => settings.voice_over,
        DeviceToggle::NetworkEnabled => settings.network_enabled,
    }
}

/// Whether the tools panel sits beside the device in a tab this wide, or
/// over it in a narrower one, as upstream's `@[700px]` container query.
pub fn docked(tab_width: f32) -> bool {
    tab_width >= 700.
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::device::{DeviceForegroundApp, LiquidGlass};

    fn read() -> DeviceSettings {
        DeviceSettings {
            reduce_motion: Some(false),
            increase_contrast: Some(true),
            reduce_transparency: Some(false),
            show_borders: Some(false),
            voice_over: Some(false),
            liquid_glass: Some(LiquidGlass::Clear),
            network_enabled: Some(true),
            ..DeviceSettings::default()
        }
    }

    fn ios(settings: Option<&DeviceSettings>) -> ToolsInput<'_> {
        ToolsInput {
            platform: DevicePlatform::Ios,
            settings,
            pending: false,
            foreground: Some("com.example.app"),
        }
    }

    #[test]
    fn a_simulator_has_its_own_tools() {
        let settings = read();
        let tools = ios(Some(&settings)).tools();
        assert!(tools.enabled && tools.simulator);
        assert_eq!(tools.liquid_glass, Some(true));
        assert!(tools.color_filter && !tools.orientation);
        let order: Vec<_> = tools.switches.iter().map(|s| s.setting).collect();
        assert_eq!(
            order,
            [
                DeviceToggle::ReduceMotion,
                DeviceToggle::IncreaseContrast,
                DeviceToggle::ReduceTransparency,
                DeviceToggle::ShowBorders,
                DeviceToggle::VoiceOver,
            ]
        );
        assert!(tools.switches[1].on);
        assert!(tools.clear_location && tools.reset_permission && tools.event_log);
        assert_eq!(tools.permissions.len(), 11);
        assert_eq!(tools.push, Some(true));
    }

    #[test]
    fn an_emulator_turns_and_has_a_network_switch() {
        let settings = read();
        let tools = ToolsInput {
            platform: DevicePlatform::Android,
            ..ios(Some(&settings))
        }
        .tools();
        assert!(!tools.simulator && tools.orientation && !tools.color_filter);
        assert_eq!(tools.liquid_glass, None);
        let order: Vec<_> = tools.switches.iter().map(|s| s.setting).collect();
        assert_eq!(
            order,
            [DeviceToggle::ReduceMotion, DeviceToggle::NetworkEnabled]
        );
        assert!(!tools.clear_location && !tools.reset_permission && !tools.event_log);
        assert_eq!(tools.permissions, &ANDROID_PERMISSIONS);
        assert_eq!(tools.push, None);
    }

    #[test]
    fn tools_wait_for_the_settings_and_a_change_in_flight() {
        let unread = ios(None).tools();
        assert!(!unread.enabled);
        assert!(unread.switches.iter().all(|s| !s.enabled && !s.on));
        assert_eq!(unread.liquid_glass, Some(false));
        assert_eq!(unread.push, Some(false));
        let settings = read();
        let changing = ToolsInput {
            pending: true,
            ..ios(Some(&settings))
        }
        .tools();
        assert!(!changing.enabled);
        assert!(changing.switches.iter().all(|s| !s.enabled));
    }

    #[test]
    fn settings_the_host_could_not_read_stay_off() {
        let settings = DeviceSettings {
            reduce_motion: Some(true),
            ..DeviceSettings::default()
        };
        let tools = ios(Some(&settings)).tools();
        assert!(tools.switches[0].enabled && tools.switches[0].on);
        assert!(tools.switches[1..].iter().all(|s| !s.enabled));
        assert_eq!(tools.liquid_glass, Some(false));
    }

    #[test]
    fn a_push_needs_an_app_in_front() {
        let settings = read();
        let tools = ToolsInput {
            foreground: None,
            ..ios(Some(&settings))
        }
        .tools();
        assert_eq!(tools.push, Some(false));
    }

    #[test]
    fn the_hub_names_the_app_in_front_once_it_said() {
        let detail = DeviceDetail {
            host_id: "local".into(),
            device_id: "d".into(),
            settings: DeviceSettings::default(),
            foreground_app: Some(DeviceForegroundApp {
                id: "com.read".into(),
            }),
        };
        assert_eq!(foreground_app(None, Some(&detail)), Some("com.read"));
        assert_eq!(
            foreground_app(Some(Some("com.hub")), Some(&detail)),
            Some("com.hub")
        );
        assert_eq!(foreground_app(Some(None), Some(&detail)), None);
        assert_eq!(foreground_app(None, None), None);
    }

    #[test]
    fn home_leaves_no_app_in_front_of_a_simulator() {
        let hub = Some(Some("com.apple.Preferences".to_owned()));
        assert_eq!(
            foreground_after_home(DevicePlatform::Ios, hub.clone()),
            Some(None)
        );
        // Before the hub said anything, the settings read would stand in;
        // a simulator's names no app, and Home leaves none either way.
        assert_eq!(foreground_after_home(DevicePlatform::Ios, None), Some(None));
        // An emulator's hub says nothing; its settings name the app.
        assert_eq!(foreground_after_home(DevicePlatform::Android, None), None);
    }

    #[test]
    fn terminating_the_app_in_front_leaves_none() {
        let hub = Some(Some("com.apple.Preferences".to_owned()));
        let after = foreground_after_terminate(hub.clone(), "com.apple.Preferences");
        assert_eq!(after, Some(None));
        assert_eq!(
            foreground_app(after.as_ref().map(Option::as_deref), None),
            None
        );
        // Another app was terminated: the one in front still is.
        assert_eq!(foreground_after_terminate(hub.clone(), "com.other"), hub);
        // Nothing said yet, as on an emulator: its settings read stands.
        assert_eq!(
            foreground_after_terminate(None, "com.apple.Preferences"),
            None
        );
        assert_eq!(
            foreground_after_terminate(Some(None), "com.apple.Preferences"),
            Some(None)
        );
    }

    fn command_failed() -> DeviceCallError {
        DeviceCallError::Device(DeviceError::DeviceOperationError {
            operation: "terminate".to_owned(),
            reason: OperationFailure::CommandFailed,
            exit_code: Some(149),
        })
    }

    #[test]
    fn relaunch_terminates_then_launches_the_same_app() {
        let mut relaunch = Relaunch::new("com.apple.Preferences");
        assert_eq!(
            relaunch.terminate(),
            DeviceAction::TerminateApp {
                app_id: "com.apple.Preferences".to_owned()
            }
        );
        assert_eq!(
            relaunch.after_terminate(Ok(())),
            Some(DeviceAction::LaunchApp {
                app_id: "com.apple.Preferences".to_owned()
            })
        );
    }

    #[test]
    fn relaunch_launches_an_app_that_was_no_longer_running() {
        // A simulator's terminate fails for an app that is not running;
        // the launch starts it all the same.
        let mut relaunch = Relaunch::new("com.example.app");
        assert_eq!(
            relaunch.after_terminate(Err(&command_failed())),
            Some(DeviceAction::LaunchApp {
                app_id: "com.example.app".to_owned()
            })
        );
    }

    #[test]
    fn relaunch_ends_when_terminate_could_not_reach_the_device() {
        for error in [
            DeviceCallError::Device(DeviceError::DeviceNotFoundError {
                device_id: "sim".to_owned(),
            }),
            DeviceCallError::Device(DeviceError::DeviceHostUnavailableError {
                host_id: "mac".to_owned(),
                host_label: None,
                reason: "offline".to_owned(),
            }),
            DeviceCallError::Device(DeviceError::DeviceOperationError {
                operation: "terminate".to_owned(),
                reason: OperationFailure::RequestFailed,
                exit_code: None,
            }),
            DeviceCallError::Other("The connection closed.".to_owned()),
        ] {
            let mut relaunch = Relaunch::new("com.example.app");
            assert_eq!(relaunch.after_terminate(Err(&error)), None, "{error:?}");
        }
    }

    #[test]
    fn relaunch_keeps_the_app_in_front_unless_it_only_terminated() {
        let app = "com.apple.Preferences";
        let hub = Some(Some(app.to_owned()));

        // Terminated and launched again: the app is still in front, where
        // Terminate alone would have cleared it.
        let mut relaunch = Relaunch::new(app);
        relaunch.after_terminate(Ok(()));
        assert_eq!(relaunch.foreground_after(hub.clone(), true), hub);

        // Terminated, then the launch failed: the app has left the front.
        assert_eq!(relaunch.foreground_after(hub.clone(), false), Some(None));

        // Never terminated: the app may still run, so the word stands.
        let mut relaunch = Relaunch::new(app);
        relaunch.after_terminate(Err(&command_failed()));
        assert_eq!(relaunch.foreground_after(hub.clone(), false), hub);
        let mut relaunch = Relaunch::new(app);
        relaunch.after_terminate(Err(&DeviceCallError::Other("closed".to_owned())));
        assert_eq!(relaunch.foreground_after(hub.clone(), false), hub);

        // Home went to the home screen meanwhile; the launch brings the app
        // back, which the hub then tells.
        let mut relaunch = Relaunch::new(app);
        relaunch.after_terminate(Ok(()));
        assert_eq!(relaunch.foreground_after(Some(None), true), Some(None));
    }

    #[test]
    fn locations_are_numbers_on_the_globe() {
        assert_eq!(
            parse_location("37.7749", " -122.4194 "),
            Some((37.7749, -122.4194))
        );
        assert_eq!(parse_location("-90", "180"), Some((-90., 180.)));
        assert_eq!(parse_location("90.1", "0"), None);
        assert_eq!(parse_location("0", "-180.5"), None);
        assert_eq!(parse_location("", "0"), None);
        assert_eq!(parse_location("0", "  "), None);
        assert_eq!(parse_location("north", "0"), None);
        assert_eq!(parse_location("inf", "0"), None);
        assert_eq!(parse_location("NaN", "0"), None);
    }

    #[test]
    fn presets_fill_the_fields_as_upstream_writes_them() {
        let (latitude, longitude) = City::NewYork.coordinates();
        assert_eq!(coordinate_text(latitude), "40.7128");
        assert_eq!(coordinate_text(longitude), "-74.006");
        let (latitude, _) = City::Tokyo.coordinates();
        assert_eq!(coordinate_text(latitude), "35.6762");
    }

    #[test]
    fn a_permission_goes_to_the_typed_app_or_the_one_in_front() {
        assert_eq!(
            permission_app("  com.typed ", Some("com.front")),
            Some("com.typed".into())
        );
        assert_eq!(
            permission_app(" ", Some("com.front")),
            Some("com.front".into())
        );
        assert_eq!(permission_app("", None), None);
    }

    #[test]
    fn fields_send_their_trimmed_text() {
        assert_eq!(submitted("  myapp://x "), Some("myapp://x".into()));
        assert_eq!(submitted("   "), None);
    }

    #[test]
    fn the_panel_docks_in_a_wide_tab() {
        assert!(docked(700.));
        assert!(!docked(699.));
    }
}
