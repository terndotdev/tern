//! The device settings: the frame around a device's screen, the keyboard an
//! iOS simulator starts with, whether a device floats over the conversation on
//! its own, the Xcode tern reads simulator frames from, and whether agents may
//! use the Mac app tab's window.

use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::device::DeviceKeyboard;
use tern_ui::{Sends, look};

use crate::prefs;
use crate::text::t;
use crate::xcode::XcodeSetting;

/// One setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    DeviceFrame,
    SimulatorKeyboard,
    AutoFloat,
    Xcode,
    /// Whether agents may use the Mac app tab's window, on macOS.
    MacAppAgents,
}

/// Whether agents may use the Mac app tab's window, a setting of this Mac's
/// server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacAppAgents {
    /// Another server is on screen, so it cannot be changed here.
    Elsewhere,
    /// The server has not sent its settings yet.
    Unknown,
    Set(bool),
}

/// The settings [`prefs`] does not hold, and how to save a change to each.
pub struct Settings<'a> {
    pub xcode: &'a Entity<XcodeSetting>,
    pub auto_float: bool,
    pub mac_app_agents: MacAppAgents,
    pub save_auto_float: fn(bool, &mut App),
    /// The switch shows the change once the server confirms it.
    pub save_mac_app_agents: Sends<bool>,
}

impl Item {
    /// The Devices section's settings on this platform, in the order it
    /// lists them. Xcode, and the simulator frames tern reads from it, are
    /// only on macOS.
    pub fn in_section() -> Vec<Item> {
        let mut items = vec![Item::DeviceFrame, Item::SimulatorKeyboard, Item::AutoFloat];
        if cfg!(target_os = "macos") {
            items.push(Item::Xcode);
        }
        items
    }

    /// A label, what the setting does, and words it is also found by.
    pub fn texts(self, cx: &App) -> [&'static str; 3] {
        let t = t(cx);
        match self {
            Item::DeviceFrame => [
                t.setting_device_frame,
                t.setting_device_frame_help,
                t.setting_device_frame_keywords,
            ],
            Item::SimulatorKeyboard => [
                t.setting_simulator_keyboard,
                t.setting_simulator_keyboard_help,
                t.setting_simulator_keyboard_keywords,
            ],
            Item::AutoFloat => [
                t.setting_auto_float,
                t.setting_auto_float_help,
                t.setting_auto_float_keywords,
            ],
            Item::Xcode => [
                t.setting_xcode,
                t.setting_xcode_help,
                t.setting_xcode_keywords,
            ],
            Item::MacAppAgents => [
                t.setting_mac_app_agents,
                t.setting_mac_app_agents_help,
                t.setting_mac_app_agents_keywords,
            ],
        }
    }
}

fn switch(id: &'static str, on: bool, save: impl Fn(bool, &mut App) + 'static) -> Switch {
    Switch::new(id)
        .checked(on)
        .on_change(move |on, _, cx| save(*on, cx))
}

/// `item`'s row.
pub fn row(item: Item, settings: &Settings, cx: &App) -> AnyElement {
    let [label, mut help, _] = item.texts(cx);
    let control = match item {
        // The plain frame is available even without Xcode.
        Item::DeviceFrame => switch(
            "device-frame",
            prefs::get(cx).device_frame,
            prefs::set_device_frame,
        )
        .into_any_element(),
        Item::SimulatorKeyboard => {
            let r = t(cx).rail;
            look::choices(
                "simulator-keyboard",
                [
                    (DeviceKeyboard::Hardware, r.hardware_keyboard),
                    (DeviceKeyboard::Software, r.software_keyboard),
                ],
                prefs::get(cx).simulator_keyboard,
                prefs::set_simulator_keyboard,
                cx,
            )
        }
        Item::AutoFloat => {
            switch("auto-float", settings.auto_float, settings.save_auto_float).into_any_element()
        }
        Item::Xcode => return settings.xcode.clone().into_any_element(),
        Item::MacAppAgents => {
            let set = match settings.mac_app_agents {
                MacAppAgents::Elsewhere => {
                    help = t(cx).setting_mac_app_agents_elsewhere;
                    None
                }
                MacAppAgents::Unknown => {
                    help = t(cx).setting_mac_app_agents_unknown;
                    None
                }
                MacAppAgents::Set(on) => Some(on),
            };
            let save = settings.save_mac_app_agents.clone();
            switch("mac-app-agents", set == Some(true), move |on, cx| {
                save.send(on, cx);
            })
            .disabled(set.is_none())
            .into_any_element()
        }
    };
    let help = look::with_code(help, cx);
    look::setting_row(label, Some(help), control, cx)
}
