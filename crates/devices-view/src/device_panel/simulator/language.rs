//! Has an iOS simulator type in the language the computer types in.
//!
//! tern sends keys, and iOS makes the text of them, so a switch of the
//! computer's language has to reach iOS as well. The server sets the language
//! outright, and never by a key that moves to another one, so the two cannot end
//! up the wrong way round. When it cannot, as on an older server, the keys type
//! as iOS has it.
//!
//! - Only the simulator with the focus is told: as it gets the focus, as the
//!   computer switches, and at a key, which catches a switch made while another
//!   app was in front.
//! - The keys wait only when the language differs from the one iOS was last set
//!   to ([`Told`]), or when none was since the simulator turned on.
//! - Who switches the language inside iOS gets to keep it, until the computer's
//!   changes or the simulator gets the focus again. Then iOS is asked what it
//!   types in, without holding the keys up, and set only if it differs.

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::*;
use tern_devices::server as device_server;
use tern_devices::simulator_typing::Held;
use tern_protocol::device::{DeviceAction, DeviceActionInput, DevicePlatform, DeviceSummary};

use super::super::{DeviceInput, DevicePanel};
use crate::input_language;

/// How long a key waits for iOS to change its language. It takes about a second,
/// and longer on a busy Mac. Later, a key in the wrong language is better than
/// none.
pub(super) const PATIENCE: Duration = Duration::from_secs(3);

/// The language each simulator, by UDID, was last told to type in, by any panel
/// since it turned on. One that could not be set counts too, or each key would
/// wait for the next try, which the next focus makes.
#[derive(Default)]
struct Told(HashMap<String, String>);

impl Global for Told {}

/// Forgets the language of each of `devices` that is off.
pub(super) fn forget_turned_off(devices: &[DeviceSummary], cx: &mut App) {
    let told = &mut cx.default_global::<Told>().0;
    for device in devices.iter().filter(|device| !device.booted) {
        told.remove(&device.id);
    }
}

#[derive(Default)]
pub(in crate::device_panel) struct Language {
    /// The language on its way to the simulator. One goes at a time, so a late
    /// answer never belongs to a language from before.
    asked: Option<(String, Task<()>)>,
    held: Held,
    /// Lets go of what is held when the answer takes too long.
    giving_up: Option<Task<()>>,
}

impl DevicePanel {
    /// Sends `message` to the simulator, behind the keys that wait.
    pub(in crate::device_panel) fn send(&mut self, message: Vec<u8>, cx: &mut Context<Self>) {
        if let Some(message) = self.language.held.follow(message) {
            cx.emit(DeviceInput(message));
        }
    }

    /// Sends the messages of a key once iOS types in the computer's language.
    pub(super) fn type_key(&mut self, messages: Vec<Vec<u8>>, cx: &mut Context<Self>) {
        let language = self.follow_computer(cx);
        for message in messages {
            match &language {
                Some(language) => {
                    self.language.held.hold(language, message);
                    self.wait(cx);
                }
                None => self.send(message, cx),
            }
        }
    }

    /// The simulator is about to get the focus.
    pub(super) fn focus_coming(&mut self, cx: &mut Context<Self>) {
        if self.language.asked.is_none()
            && let Some(language) = self.computer_language(cx)
        {
            self.ask(language, cx);
        }
    }

    /// The computer types in another language, or with another layout.
    pub(in crate::device_panel) fn computer_switched(&mut self, cx: &mut Context<Self>) {
        if self.has_focus(cx) {
            self.follow_computer(cx);
        }
    }

    /// Starts over, as after the simulator restarted.
    pub(in crate::device_panel) fn forget_language(&mut self, cx: &mut Context<Self>) {
        self.language = Language::default();
        cx.default_global::<Told>().0.remove(&self.device);
    }

    /// The computer's language when iOS was not told it yet, which it is then.
    /// A key waits for it.
    fn follow_computer(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let language = self.computer_language(cx)?;
        if self.told(cx) == Some(&language) {
            return None;
        }
        if self.language.asked.is_none() {
            self.ask(language.clone(), cx);
        }
        Some(language)
    }

    /// The language the computer types in, when this device takes keys and runs
    /// where the server can set it.
    fn computer_language(&self, cx: &App) -> Option<String> {
        let can_set = self.platform == DevicePlatform::Ios
            && self.takes_keys()
            && self.rail_input(cx).runs_host_commands();
        can_set.then(|| input_language::current(cx)).flatten()
    }

    fn told<'a>(&self, cx: &'a App) -> Option<&'a String> {
        cx.try_global::<Told>()?.0.get(&self.device)
    }

    fn note_told(&self, language: String, cx: &mut App) {
        let told = &mut cx.default_global::<Told>().0;
        told.insert(self.device.clone(), language);
    }

    fn has_focus(&self, cx: &mut Context<Self>) -> bool {
        let front = cx.active_window();
        front.is_some_and(|front| {
            let focused = front.update(cx, |_, window, _| self.simulator_focus.is_focused(window));
            focused.unwrap_or(false)
        })
    }

    fn ask(&mut self, language: String, cx: &mut Context<Self>) {
        let Some(backend) = &self.backend else {
            return;
        };
        // Until the answer, it can type in either one. A key typed in the one from
        // before, which the computer went back to, waits too.
        if self.told(cx) != Some(&language) {
            cx.default_global::<Told>().0.remove(&self.device);
        }
        let answer = device_server::act(
            backend,
            DeviceActionInput {
                host_id: self.host_id.clone(),
                device_id: self.device.clone(),
                action: DeviceAction::SetKeyboardLanguage {
                    value: language.clone(),
                },
            },
        );
        let asking = cx.spawn(async move |this, cx| {
            // A failure needs no banner over the screen: typing goes on as it did,
            // and the next focus tries again.
            let _ = answer.await;
            let _ = this.update(cx, Self::answered);
        });
        self.language.asked = Some((language, asking));
    }

    fn answered(&mut self, cx: &mut Context<Self>) {
        let Some((language, asking)) = self.language.asked.take() else {
            return;
        };
        // This task is the one running; let it finish.
        asking.detach();
        let ready = self.language.held.release(&language);
        self.note_told(language, cx);
        for message in ready {
            cx.emit(DeviceInput(message));
        }
        self.language.giving_up = None;
        if let Some(next) = self.language.held.waits_for() {
            let next = next.to_owned();
            self.ask(next, cx);
            self.wait(cx);
        } else if self.has_focus(cx) {
            self.follow_computer(cx);
        }
    }

    /// Lets the keys that are held go in time, whatever iOS types in then.
    fn wait(&mut self, cx: &mut Context<Self>) {
        if self.language.giving_up.is_some() {
            return;
        }
        let late = cx.background_executor().timer(PATIENCE);
        self.language.giving_up = Some(cx.spawn(async move |this, cx| {
            late.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(done) = this.language.giving_up.take() {
                    done.detach();
                }
                // The next keys would wait as long for the same answer.
                if let Some(language) = this.computer_language(cx) {
                    this.note_told(language, cx);
                }
                for message in this.language.held.release_all() {
                    cx.emit(DeviceInput(message));
                }
            });
        }));
    }
}
