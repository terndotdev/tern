//! The controls rail beside a device's screen: which controls it shows for
//! the device's platform and host, and which of them take a press now. The
//! remote beside a floating device has the same ones ([`Rail::remote`]).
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
    /// Whether the device folds.
    pub folds: bool,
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
    /// Turns the device a quarter.
    pub rotate: Option<Control>,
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
    /// Folds and unfolds a device that does.
    pub fold: Option<Control>,
}

/// One of the rail's controls, by what it is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Home,
    AppSwitcher,
    Back,
    Recents,
    Rotate,
    Appearance,
    TextSize,
    Keyboard,
    Tools,
    Screenshot,
    Frame,
    Restore,
    Fold,
}

/// Where the remote has a control of the rail, and how far down there.
enum OnRemote {
    Button(u8),
    /// In its menu of more.
    Menu(u8),
    Nowhere,
}

impl Part {
    /// The app switcher of both platforms stands right below Home, so a hand
    /// that knows one remote knows the other.
    fn on_remote(self) -> OnRemote {
        match self {
            Part::Home => OnRemote::Button(0),
            Part::AppSwitcher | Part::Recents => OnRemote::Button(1),
            Part::Back => OnRemote::Button(2),
            Part::Rotate => OnRemote::Button(3),
            Part::Screenshot => OnRemote::Button(4),
            Part::Tools => OnRemote::Button(5),
            Part::Appearance => OnRemote::Menu(0),
            Part::TextSize => OnRemote::Menu(1),
            Part::Keyboard => OnRemote::Menu(2),
            Part::Frame => OnRemote::Menu(3),
            Part::Fold => OnRemote::Menu(4),
            // Rotate brings the device upright too.
            Part::Restore => OnRemote::Nowhere,
        }
    }
}

/// What the remote beside a floating device has of the rail, each from top to
/// bottom. The card's own, such as the grip it is moved by, are not among them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Remote {
    pub buttons: Vec<(Part, Control)>,
    pub menu: Vec<(Part, Control)>,
}

impl Rail {
    /// Those the device has, as the rail has them from top to bottom.
    pub fn parts(&self) -> Vec<(Part, Control)> {
        let Rail {
            home,
            app_switcher,
            back,
            recents,
            rotate,
            appearance,
            next_appearance: _,
            text_size,
            keyboard,
            keyboard_unread: _,
            tools,
            screenshot,
            framed_view,
            restore,
            fold,
        } = *self;
        let parts = [
            (Part::Home, Some(home)),
            (Part::AppSwitcher, app_switcher),
            (Part::Back, back),
            (Part::Recents, recents),
            (Part::Rotate, rotate),
            (Part::Appearance, appearance),
            (Part::TextSize, text_size),
            (Part::Keyboard, keyboard),
            (Part::Tools, tools),
            (Part::Screenshot, screenshot),
            (Part::Frame, Some(framed_view)),
            (Part::Restore, restore),
            (Part::Fold, fold),
        ];
        let there = parts.into_iter();
        there
            .filter_map(|(part, control)| Some((part, control?)))
            .collect()
    }

    /// The same for the remote of a floating device. None of them takes a press
    /// while the device is `away`, as it restarts.
    pub fn remote(&self, away: bool) -> Remote {
        let (mut buttons, mut menu) = (Vec::new(), Vec::new());
        for (part, control) in self.parts() {
            let control = Control {
                enabled: control.enabled && !away,
            };
            match part.on_remote() {
                OnRemote::Button(at) => buttons.push((at, part, control)),
                OnRemote::Menu(at) => menu.push((at, part, control)),
                OnRemote::Nowhere => {}
            }
        }
        let in_order = |mut parts: Vec<(u8, Part, Control)>| {
            parts.sort_by_key(|(at, ..)| *at);
            let parts = parts.into_iter();
            parts.map(|(_, part, control)| (part, control)).collect()
        };
        Remote {
            buttons: in_order(buttons),
            menu: in_order(menu),
        }
    }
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
        // An emulator turns by a command on its host, a simulator through the hub.
        let rotate = if android {
            host_commands.then_some(Control {
                enabled: !self.settings_locked(),
            })
        } else {
            (!simlock).then_some(input)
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
            fold: self.folds.then_some(input),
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
        assert_eq!(rail.rotate, Some(Control { enabled: true }));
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
        assert_eq!(rail.rotate, Some(Control { enabled: true }));
        let remote = RailInput {
            host_kind: Some(HostKind::Eas),
            ..android
        };
        assert_eq!(remote.rail().rotate, None);
        // Its host turns it, so it waits as its settings do.
        let changing = RailInput {
            pending: true,
            ..ios_local()
        };
        for (platform, enabled) in [
            (DevicePlatform::Android, false),
            (DevicePlatform::Ios, true),
        ] {
            let input = RailInput {
                platform: Some(platform),
                ..changing.clone()
            };
            assert_eq!(input.rail().rotate, Some(Control { enabled }));
        }
    }

    fn named(parts: &[(Part, Control)]) -> Vec<Part> {
        parts.iter().map(|(part, _)| *part).collect()
    }

    #[test]
    fn the_remotes_of_both_platforms_have_their_buttons_at_the_same_place() {
        let simulator = ios_local();
        let emulator = RailInput {
            platform: Some(DevicePlatform::Android),
            ..ios_local()
        };
        let simulator = simulator.rail().remote(false);
        let emulator = emulator.rail().remote(false);
        use Part::*;
        assert_eq!(
            named(&simulator.buttons),
            [Home, AppSwitcher, Rotate, Screenshot, Tools]
        );
        assert_eq!(
            named(&emulator.buttons),
            [Home, Recents, Back, Rotate, Screenshot, Tools]
        );
        assert_eq!(
            named(&simulator.menu),
            [Appearance, TextSize, Keyboard, Frame]
        );
        assert_eq!(named(&emulator.menu), [Appearance, TextSize, Frame]);

        let folds = RailInput {
            folds: true,
            ..ios_local()
        };
        assert_eq!(
            named(&folds.rail().remote(false).menu),
            [Appearance, TextSize, Keyboard, Frame, Fold]
        );
    }

    #[test]
    fn the_remote_goes_by_the_rules_of_the_rail_and_rests_while_the_device_is_away() {
        let lent = RailInput {
            host_kind: Some(HostKind::Simlock),
            input_connected: false,
            ..ios_local()
        };
        let remote = lent.rail().remote(false);
        assert_eq!(named(&remote.buttons), [Part::Home, Part::AppSwitcher]);
        assert!(remote.buttons.iter().all(|(_, control)| !control.enabled));
        assert_eq!(remote.menu, [(Part::Frame, Control { enabled: true })]);

        let restarting = ios_local().rail().remote(true);
        let all = restarting.buttons.iter().chain(&restarting.menu);
        assert!(all.clone().count() > 0);
        assert!(all.clone().all(|(_, control)| !control.enabled));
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
        assert_eq!(rail.rotate, Some(Control { enabled: false }));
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
