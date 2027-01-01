//! What an iOS simulator takes from the computer's keyboard, and which
//! keyboard iOS uses.
//!
//! The keys go to the simulator as keys, with no input method between: iOS
//! makes the text of them, as it does in Simulator (`tern_devices::simulator_keys`).
//! An Android emulator takes text, which `android` sends.

mod language;

use std::collections::HashSet;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use tern_devices::server as device_server;
use tern_devices::simulator_keys::{KeyModifiers, key_messages, paste_message};
use tern_protocol::device::{
    DeviceAction, DeviceActionInput, DeviceKeyboard, DevicePlatform, DeviceSummary,
};
use tern_ui::shortcut::PRIMARY_IS_CONTROL;

use super::DevicePanel;
use crate::{input_language, prefs};

pub(super) use language::Language;

actions!(
    simulator,
    [
        /// Paste the clipboard's text into the simulator.
        SimulatorPaste,
        /// Press Tab in the simulator.
        SimulatorTab,
        /// Press Shift-Tab in the simulator.
        SimulatorBackTab,
    ]
);

/// The key context of a simulator's screen that has the focus.
const CONTEXT: &str = "Simulator";

/// Binds the keys a simulator keeps for itself. They are not tern's commands,
/// as a terminal's are not, so the keyboard settings leave them.
pub fn init(cx: &mut App) {
    input_language::init(cx);
    let paste = if PRIMARY_IS_CONTROL {
        "ctrl-v"
    } else {
        "cmd-v"
    };
    cx.bind_keys([
        KeyBinding::new(paste, SimulatorPaste, Some(CONTEXT)),
        // The window binds Tab to move focus; a form in the simulator does
        // too.
        KeyBinding::new("tab", SimulatorTab, Some(CONTEXT)),
        KeyBinding::new("shift-tab", SimulatorBackTab, Some(CONTEXT)),
    ]);
}

/// Whether the simulator uses the keyboard its settings name.
///
/// The hub calls the hardware keyboard on until someone switches it, though a
/// simulator that starts without Simulator.app shows the software one. So the
/// first time a panel reads "hardware", it sets a keyboard, or the menu would
/// check one that is not in use: the default of tern's settings, or the hardware
/// one again when it was picked before ([`Picked`]).
///
/// It waits until the panel's stream is connected. The hub's first connection
/// to a simulator since it started brings the software keyboard back, whatever
/// was set before.
#[derive(Default)]
pub(super) struct Settled {
    pub(super) done: bool,
    /// The stream connected since the simulator started.
    connected: bool,
    /// The hardware keyboard being set.
    setting: Option<Task<()>>,
}

/// The simulators, by UDID, whose keyboard was picked since they turned on, by
/// the user in the menu or by the default as tern first showed them.
///
/// The simulator keeps the keyboard itself until it turns off. This only tells
/// a hardware keyboard that was picked from one nobody picked, which the hub
/// does not, so a panel that opens again leaves the user's choice. It is gone
/// as tern quits.
#[derive(Default)]
struct Picked(HashSet<String>);

impl Global for Picked {}

/// Has the default apply again to each of `devices` that is off, and forgets
/// its language. Call with what a server lists, also while no panel shows them.
pub fn forget_turned_off(devices: &[DeviceSummary], cx: &mut App) {
    language::forget_turned_off(devices, cx);
    let off = devices.iter().filter(|device| !device.booted);
    let picked = &mut cx.default_global::<Picked>().0;
    for device in off {
        picked.remove(&device.id);
    }
}

impl DevicePanel {
    fn was_picked(&self, cx: &App) -> bool {
        let picked = cx.try_global::<Picked>();
        picked.is_some_and(|picked| picked.0.contains(&self.device))
    }

    fn note_picked(&self, cx: &mut App) {
        let picked = &mut cx.default_global::<Picked>().0;
        picked.insert(self.device.clone());
    }

    /// Whether the simulator takes the computer's keys now.
    pub(super) fn takes_keys(&self) -> bool {
        self.platform == DevicePlatform::Ios
            && self.input_connected()
            && self
                .screen
                .as_ref()
                .is_some_and(|screen| !screen.keyboard_unavailable)
    }

    /// Takes the keys pressed while `picture` has the focus.
    pub(super) fn take_keys(
        &self,
        picture: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        picture
            .track_focus(&self.simulator_focus)
            .key_context(CONTEXT)
            // Ahead of the press itself, which gives it the focus.
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                if !this.simulator_focus.is_focused(window) {
                    this.focus_coming(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SimulatorPaste, _, cx| this.paste_clipboard(cx)))
            .on_action(cx.listener(|this, _: &SimulatorTab, _, cx| {
                this.press_key("tab", KeyModifiers::default(), cx);
            }))
            .on_action(cx.listener(|this, _: &SimulatorBackTab, _, cx| {
                let shift = KeyModifiers {
                    shift: true,
                    ..KeyModifiers::default()
                };
                this.press_key("tab", shift, cx);
            }))
            // tern's shortcuts ran before this, so none of them comes here.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if is_shortcut(key.modifiers) {
                    return;
                }
                let letter = key.key.len() == 1 && key.key.as_bytes()[0].is_ascii_alphabetic();
                let modifiers = KeyModifiers {
                    control: key.modifiers.control,
                    shift: key.modifiers.shift != (letter && window.capslock().on),
                    alt: key.modifiers.alt,
                };
                if this.press_key(&key.key, modifiers, cx) {
                    cx.stop_propagation();
                }
            }))
    }

    /// Presses the key `name`, and says whether a simulator has it.
    fn press_key(&mut self, name: &str, modifiers: KeyModifiers, cx: &mut Context<Self>) -> bool {
        let Some(messages) = key_messages(name, modifiers) else {
            return false;
        };
        self.type_key(messages, cx);
        true
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            return;
        };
        self.send(paste_message(&text), cx);
    }

    /// The keyboard the simulator uses, as last read.
    fn keyboard_in_use(&self) -> Option<DeviceKeyboard> {
        self.detail.as_ref()?.settings.keyboard
    }

    /// Settles the keyboard as the stream connects first, on settings read by
    /// then.
    pub(super) fn keyboard_connected(&mut self, cx: &mut Context<Self>) {
        if !self.settled.connected {
            self.settled.connected = true;
            self.read_settings(cx);
        }
    }

    /// Has the simulator use the keyboard it names, or the default when nobody
    /// picked one ([`Settled`]).
    pub(super) fn settle_keyboard(&mut self, cx: &mut Context<Self>) {
        // Only a Mac has the stream.
        let connected = self.settled.connected || !device_server::IOS_LIVE_VIEW_AVAILABLE;
        if !self.drawn || !connected || self.settled.done || self.settled.setting.is_some() {
            return;
        }
        let Some(backend) = &self.backend else {
            return;
        };
        match self.keyboard_in_use() {
            None => {}
            // Only someone's choice turns the hardware keyboard off.
            Some(DeviceKeyboard::Software) => {
                self.settled.done = true;
                self.note_picked(cx);
            }
            Some(DeviceKeyboard::Hardware) => {
                let value = if self.was_picked(cx) {
                    DeviceKeyboard::Hardware
                } else {
                    prefs::get(cx).simulator_keyboard
                };
                let answer = device_server::act(
                    backend,
                    DeviceActionInput {
                        host_id: self.host_id.clone(),
                        device_id: self.device.clone(),
                        action: DeviceAction::SetKeyboard { value },
                    },
                );
                self.settled.setting = Some(cx.spawn(async move |this, cx| {
                    let answer = answer.await;
                    let _ = this.update(cx, |this, cx| {
                        // A failure shows as that of any setting, and the
                        // button works, so the user can set either one.
                        this.settled.done = true;
                        this.settled.setting = None;
                        match answer {
                            Ok(detail) => {
                                this.revision += 1;
                                this.detail = Some(detail);
                                this.note_picked(cx);
                            }
                            Err(error) => {
                                this.settings_error = Some(this.call_error(&error, cx));
                            }
                        }
                        cx.notify();
                    });
                }));
            }
        }
    }
}

/// Whether keys pressed with `modifiers` are tern's or the system's, as
/// upstream leaves those pressed with Command to the browser.
fn is_shortcut(modifiers: Modifiers) -> bool {
    modifiers.platform || (PRIMARY_IS_CONTROL && modifiers.control)
}

/// Fills the keyboard button's menu, and keeps its check on the keyboard the
/// simulator uses, which an agent or another thread can switch meanwhile.
pub(super) fn keyboard_menu(
    menu: PopupMenu,
    panel: &WeakEntity<DevicePanel>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(open) = panel.upgrade() else {
        return menu;
    };
    let mut shown = open.read(cx).keyboard_in_use();
    let menu = fill_keyboard_menu(menu, shown, panel, cx);
    let following = cx.observe_in(&open, window, move |menu, open, window, cx| {
        let now = open.read(cx).keyboard_in_use();
        if now != shown {
            shown = now;
            menu.rebuild(window, cx, |menu, _, cx| {
                fill_keyboard_menu(menu, shown, &open.downgrade(), cx)
            });
        }
    });
    cx.on_release(move |_, _| drop(following)).detach();
    menu
}

fn fill_keyboard_menu(
    menu: PopupMenu,
    shown: Option<DeviceKeyboard>,
    panel: &WeakEntity<DevicePanel>,
    cx: &App,
) -> PopupMenu {
    let r = crate::text::t(cx).rail;
    [
        (DeviceKeyboard::Hardware, r.hardware_keyboard),
        (DeviceKeyboard::Software, r.software_keyboard),
    ]
    .into_iter()
    .fold(menu.min_w(px(160.)), |menu, (value, label)| {
        let panel = panel.clone();
        menu.item(
            PopupMenuItem::new(label)
                .checked(shown == Some(value))
                .on_click(move |_, _, cx| {
                    let _ = panel.update(cx, |this, cx| {
                        this.note_picked(cx);
                        this.act(DeviceAction::SetKeyboard { value }, cx);
                    });
                }),
        )
    })
}

#[cfg(test)]
mod tests;
