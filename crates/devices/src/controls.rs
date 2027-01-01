//! The controls rail beside a device's screen: which controls it shows for
//! the device's platform and host, and which of them take a press now.
//!
//! Ported from `upstream/apps/web/src/components/device/DeviceControlsRail.tsx`
//! and `useDeviceControls.ts`.

use std::time::Duration;

use tern_core::Instant;
use tern_protocol::device::{DeviceAppearance, DevicePlatform, DeviceSettings, HostKind};

use crate::device::{AndroidButton, android_button_message, app_switcher_message, home_message};

/// How soon a second press of Home counts as a double press, which opens
/// the app switcher.
const HOME_DOUBLE_PRESS: Duration = Duration::from_millis(400);

/// What the rail reads to lay out its controls.
#[derive(Debug, Clone, Default)]
pub struct RailInput {
    pub platform: Option<DevicePlatform>,
    /// The kind of host the device runs on, once the server said.
    pub host_kind: Option<HostKind>,
    /// Whether the device takes input: its helper socket, or an Android
    /// device's stream, is connected.
    pub input_connected: bool,
    /// Whether the device's video is coming.
    pub streaming: bool,
    /// The device's settings, once read from its host.
    pub settings: Option<DeviceSettings>,
    /// Whether a change of the device's settings is on its way.
    pub pending: bool,
    /// Whether the simulator keeps to the keyboard its settings name, which
    /// tern sees to as it opens one.
    pub keyboard_settled: bool,
    /// Whether a still capture can be requested through the hub.
    pub screenshot_available: bool,
    pub screenshot_pending: bool,
    /// Whether the screen is drawn in the device's frame.
    pub framed: bool,
}

/// How the rail turns the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotate {
    /// A press turns it a quarter, through the hub.
    Turn,
    /// A menu of portrait and landscape, set on the device's host.
    Menu,
}

/// A control the rail shows, and whether it takes a press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Control {
    pub enabled: bool,
}

/// The rail's controls, top to bottom. `None` is a control the device does
/// not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rail {
    pub home: Control,
    /// iOS's App Switcher, right below Home: one press for what a double
    /// press of Home opens.
    pub app_switcher: Option<Control>,
    /// Android's Back and Recents.
    pub back: Option<Control>,
    pub recents: Option<Control>,
    pub rotate: Option<(Rotate, Control)>,
    /// Switches the device between light and dark.
    pub appearance: Option<Control>,
    /// The look a press of `appearance` switches the device to.
    pub next_appearance: DeviceAppearance,
    pub text_size: Option<Control>,
    /// Chooses between a simulator's hardware and software keyboard.
    pub keyboard: Option<Control>,
    /// Whether `keyboard` is off because the host did not say which one is in
    /// use, such as an older hub or server.
    pub keyboard_unread: bool,
    /// Opens the device's tools.
    pub tools: Option<Control>,
    pub screenshot: Option<Control>,
    /// Turns the device's frame around the screen on or off.
    pub framed_view: Control,
    /// Brings the framed view back upright. Shown only in it.
    pub restore: Option<Control>,
}

impl RailInput {
    /// Whether the server runs commands on the device's machine, which
    /// settings need. Expo's and Simlock's hosts do not offer that.
    pub fn runs_host_commands(&self) -> bool {
        matches!(self.host_kind, Some(HostKind::Local | HostKind::Ssh))
    }

    /// Whether the device's settings cannot change now: not read yet, or a
    /// change is on its way.
    fn settings_locked(&self) -> bool {
        self.pending || self.settings.is_none()
    }

    pub fn rail(&self) -> Rail {
        let input = Control {
            enabled: self.input_connected,
        };
        let android = self.platform == Some(DevicePlatform::Android);
        let ios = self.platform == Some(DevicePlatform::Ios);
        let host_commands = self.runs_host_commands();
        let simlock = self.host_kind == Some(HostKind::Simlock);
        let settings = self.settings.as_ref();
        let rotate = if android {
            host_commands.then_some((
                Rotate::Menu,
                Control {
                    enabled: !self.settings_locked(),
                },
            ))
        } else {
            (!simlock).then_some((Rotate::Turn, input))
        };
        let appearance = settings.and_then(|settings| settings.appearance);
        let keyboard = settings.and_then(|settings| settings.keyboard);
        Rail {
            home: input,
            app_switcher: ios.then_some(input),
            back: android.then_some(input),
            recents: android.then_some(input),
            rotate,
            appearance: host_commands.then_some(Control {
                enabled: !self.settings_locked() && appearance.is_some(),
            }),
            next_appearance: match appearance {
                Some(DeviceAppearance::Dark) => DeviceAppearance::Light,
                _ => DeviceAppearance::Dark,
            },
            text_size: host_commands.then_some(Control {
                enabled: !self.settings_locked()
                    && settings.is_some_and(|settings| settings.text_size.is_some()),
            }),
            keyboard: (ios && host_commands).then_some(Control {
                enabled: !self.settings_locked() && self.keyboard_settled && keyboard.is_some(),
            }),
            keyboard_unread: ios && host_commands && settings.is_some() && keyboard.is_none(),
            tools: host_commands.then_some(Control { enabled: true }),
            screenshot: (!simlock).then_some(Control {
                enabled: self.screenshot_available && !self.screenshot_pending,
            }),
            framed_view: Control {
                enabled: self.streaming,
            },
            restore: self.framed.then_some(Control { enabled: true }),
        }
    }
}

/// What a press of Home does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomePress {
    Home,
    /// The second of a double press, or iOS's App Switcher button: the app
    /// switcher.
    AppSwitcher,
}

impl HomePress {
    /// What the press sends to a device of `platform`: to a simulator's
    /// helper, or to an emulator's stream, where the app switcher is
    /// Recents.
    pub fn message(self, platform: DevicePlatform) -> Vec<u8> {
        match (platform, self) {
            (DevicePlatform::Ios, HomePress::Home) => home_message(),
            (DevicePlatform::Ios, HomePress::AppSwitcher) => app_switcher_message(),
            (DevicePlatform::Android, HomePress::Home) => {
                android_button_message(AndroidButton::Home)
            }
            (DevicePlatform::Android, HomePress::AppSwitcher) => {
                android_button_message(AndroidButton::Recents)
            }
        }
    }
}

/// Tells a double press of Home from two single ones.
#[derive(Debug, Clone, Default)]
pub struct HomePresses {
    last: Option<Instant>,
}

impl HomePresses {
    pub fn press(&mut self, now: Instant) -> HomePress {
        let double = self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < HOME_DOUBLE_PRESS);
        // A third press starts over rather than opening the switcher again.
        self.last = (!double).then_some(now);
        if double {
            HomePress::AppSwitcher
        } else {
            HomePress::Home
        }
    }

    /// A press of the App Switcher button. A press of Home right after it
    /// is a press of its own, not the second of a double press with the
    /// Home press before it.
    pub fn app_switcher(&mut self) -> HomePress {
        self.last = None;
        HomePress::AppSwitcher
    }
}

/// The name a screenshot of the device `name` is saved under at
/// `millis` since the epoch.
pub fn screenshot_file_name(name: &str, millis: u128) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("{name}-{millis}.png")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::device::{DeviceKeyboard, DeviceTextSize};

    fn ios_local() -> RailInput {
        RailInput {
            platform: Some(DevicePlatform::Ios),
            host_kind: Some(HostKind::Local),
            input_connected: true,
            streaming: true,
            screenshot_available: true,
            keyboard_settled: true,
            settings: Some(DeviceSettings {
                appearance: Some(DeviceAppearance::Light),
                text_size: Some(DeviceTextSize::Default),
                keyboard: Some(DeviceKeyboard::Hardware),
                ..DeviceSettings::default()
            }),
            ..RailInput::default()
        }
    }

    #[test]
    fn a_local_simulator_offers_every_control() {
        let rail = ios_local().rail();
        assert!(rail.home.enabled);
        assert_eq!(rail.app_switcher, Some(Control { enabled: true }));
        assert_eq!(rail.back, None);
        assert_eq!(rail.recents, None);
        assert_eq!(rail.rotate, Some((Rotate::Turn, Control { enabled: true })));
        assert_eq!(rail.appearance, Some(Control { enabled: true }));
        assert_eq!(rail.next_appearance, DeviceAppearance::Dark);
        assert_eq!(rail.text_size, Some(Control { enabled: true }));
        assert_eq!(rail.keyboard, Some(Control { enabled: true }));
        assert!(!rail.keyboard_unread);
        assert_eq!(rail.tools, Some(Control { enabled: true }));
        assert_eq!(rail.screenshot, Some(Control { enabled: true }));
        assert_eq!(rail.restore, None);
    }

    #[test]
    fn settings_wait_for_their_read_and_for_a_change_in_flight() {
        let unread = RailInput {
            settings: None,
            ..ios_local()
        };
        assert_eq!(unread.rail().appearance, Some(Control { enabled: false }));
        assert_eq!(unread.rail().text_size, Some(Control { enabled: false }));
        let changing = RailInput {
            pending: true,
            ..ios_local()
        };
        assert_eq!(changing.rail().appearance, Some(Control { enabled: false }));
        let unknown = RailInput {
            settings: Some(DeviceSettings::default()),
            ..ios_local()
        };
        assert_eq!(unknown.rail().appearance, Some(Control { enabled: false }));
    }

    #[test]
    fn a_dark_device_offers_light() {
        let dark = RailInput {
            settings: Some(DeviceSettings {
                appearance: Some(DeviceAppearance::Dark),
                ..DeviceSettings::default()
            }),
            ..ios_local()
        };
        assert_eq!(dark.rail().next_appearance, DeviceAppearance::Light);
    }

    #[test]
    fn hosts_without_commands_leave_out_the_settings() {
        for kind in [HostKind::Eas, HostKind::Simlock] {
            let rail = RailInput {
                host_kind: Some(kind),
                ..ios_local()
            }
            .rail();
            assert_eq!(rail.appearance, None);
            assert_eq!(rail.text_size, None);
            assert_eq!(rail.keyboard, None);
            assert_eq!(rail.tools, None);
        }
        let simlock = RailInput {
            host_kind: Some(HostKind::Simlock),
            ..ios_local()
        }
        .rail();
        assert_eq!(simlock.rotate, None);
        assert_eq!(simlock.screenshot, None);
    }

    #[test]
    fn a_keyboard_that_was_not_read_is_off() {
        let unread = |input: RailInput| {
            let rail = input.rail();
            assert_eq!(rail.keyboard, Some(Control { enabled: false }));
            rail.keyboard_unread
        };
        let older = RailInput {
            settings: Some(DeviceSettings::default()),
            ..ios_local()
        };
        assert!(unread(older));
        // It only waits: for the first read, for a change on its way, and for
        // the simulator to keep to what it says.
        for waiting in [
            RailInput {
                settings: None,
                ..ios_local()
            },
            RailInput {
                pending: true,
                ..ios_local()
            },
            RailInput {
                keyboard_settled: false,
                ..ios_local()
            },
        ] {
            assert!(!unread(waiting));
        }
    }

    #[test]
    fn an_emulator_has_android_buttons_and_turns_on_its_host() {
        let android = RailInput {
            platform: Some(DevicePlatform::Android),
            ..ios_local()
        };
        let rail = android.rail();
        assert_eq!(rail.app_switcher, None);
        assert_eq!(rail.keyboard, None);
        assert!(!rail.keyboard_unread);
        assert_eq!(rail.back, Some(Control { enabled: true }));
        assert_eq!(rail.recents, Some(Control { enabled: true }));
        assert_eq!(rail.rotate, Some((Rotate::Menu, Control { enabled: true })));
        let remote = RailInput {
            host_kind: Some(HostKind::Eas),
            ..android
        };
        assert_eq!(remote.rail().rotate, None);
    }

    #[test]
    fn input_and_video_gate_their_controls() {
        let rail = RailInput {
            input_connected: false,
            streaming: false,
            screenshot_available: false,
            ..ios_local()
        }
        .rail();
        assert!(!rail.home.enabled);
        assert_eq!(rail.app_switcher, Some(Control { enabled: false }));
        assert_eq!(
            rail.rotate,
            Some((Rotate::Turn, Control { enabled: false }))
        );
        assert_eq!(rail.screenshot, Some(Control { enabled: false }));
        assert!(!rail.framed_view.enabled);
        let capturing = RailInput {
            screenshot_pending: true,
            ..ios_local()
        };
        assert_eq!(
            capturing.rail().screenshot,
            Some(Control { enabled: false })
        );
    }

    #[test]
    fn a_connected_hub_can_capture_without_live_video() {
        let rail = RailInput {
            input_connected: false,
            streaming: false,
            screenshot_available: true,
            ..ios_local()
        }
        .rail();
        assert_eq!(rail.screenshot, Some(Control { enabled: true }));
        assert!(!rail.home.enabled);
        assert!(!rail.framed_view.enabled);
    }

    #[test]
    fn restore_shows_only_in_the_framed_view() {
        let framed = RailInput {
            framed: true,
            ..ios_local()
        };
        assert_eq!(framed.rail().restore, Some(Control { enabled: true }));
        let flat = RailInput {
            framed: false,
            ..ios_local()
        };
        assert_eq!(flat.rail().restore, None);
    }

    #[test]
    fn one_frame_toggle_takes_a_press_framed_or_not_while_video_comes() {
        for framed in [true, false] {
            let streaming = RailInput {
                framed,
                ..ios_local()
            };
            assert_eq!(streaming.rail().framed_view, Control { enabled: true });
            let waiting = RailInput {
                streaming: false,
                ..streaming
            };
            assert_eq!(waiting.rail().framed_view, Control { enabled: false });
        }
    }

    #[test]
    fn a_quick_second_home_press_opens_the_app_switcher() {
        let mut presses = HomePresses::default();
        let start = Instant::now();
        assert_eq!(presses.press(start), HomePress::Home);
        let second = start + Duration::from_millis(300);
        assert_eq!(presses.press(second), HomePress::AppSwitcher);
        let third = second + Duration::from_millis(100);
        assert_eq!(presses.press(third), HomePress::Home);
        let late = third + Duration::from_millis(500);
        assert_eq!(presses.press(late), HomePress::Home);
    }

    #[test]
    fn the_app_switcher_shows_only_for_a_known_ios_device() {
        for kind in [HostKind::Eas, HostKind::Simlock] {
            let remote = RailInput {
                host_kind: Some(kind),
                ..ios_local()
            };
            assert_eq!(remote.rail().app_switcher, Some(Control { enabled: true }));
        }
        let unknown = RailInput {
            platform: None,
            ..ios_local()
        };
        assert_eq!(unknown.rail().app_switcher, None);
    }

    #[test]
    fn the_app_switcher_button_sends_what_a_double_home_press_sends() {
        let mut presses = HomePresses::default();
        let press = presses.app_switcher();
        assert_eq!(press, HomePress::AppSwitcher);
        assert_eq!(press.message(DevicePlatform::Ios), app_switcher_message());
        assert_eq!(HomePress::Home.message(DevicePlatform::Ios), home_message());
        assert_eq!(
            press.message(DevicePlatform::Android),
            android_button_message(AndroidButton::Recents)
        );
        assert_eq!(
            HomePress::Home.message(DevicePlatform::Android),
            android_button_message(AndroidButton::Home)
        );
    }

    #[test]
    fn home_after_the_app_switcher_button_is_a_single_press() {
        let mut presses = HomePresses::default();
        let start = Instant::now();
        assert_eq!(presses.press(start), HomePress::Home);
        assert_eq!(presses.app_switcher(), HomePress::AppSwitcher);
        let soon = start + Duration::from_millis(200);
        assert_eq!(presses.press(soon), HomePress::Home);
        let double = soon + Duration::from_millis(200);
        assert_eq!(presses.press(double), HomePress::AppSwitcher);
    }

    #[test]
    fn screenshots_are_named_after_the_device() {
        assert_eq!(
            screenshot_file_name("iPhone 17 Pro (2)", 42),
            "iPhone-17-Pro--2--42.png"
        );
    }
}
