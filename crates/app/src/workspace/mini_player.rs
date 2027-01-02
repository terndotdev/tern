//! The floating player's ties to the workspace. The player, its card and
//! a screen's separate window are `tern_devices_view::mini_player`; this
//! holds what they read of the workspace. What shows on a card or in the
//! window, the state knows.

use std::cell::Cell;
use std::rc::Rc;

use tern_connections::servers::ServerThread;
use tern_devices::DeviceKey;
use tern_devices::apart::WindowId;
use tern_devices::mini_player::{Left, Player, Source};
pub(super) use tern_devices_view::mini_player::PlayerDrag;
use tern_devices_view::mini_player::{Host, WindowPlace};

use super::*;
use crate::state::DevicesChange;
use crate::window_state;

#[cfg(test)]
mod tests;

/// What draws the card of the thread on screen and the separate window.
pub(super) type Floating = tern_devices_view::mini_player::Floating<ServerThread>;

impl Host for Workspace {
    type Thread = ServerThread;

    #[cfg(target_os = "linux")]
    const LINUX_APP_ID: &'static str = crate::LINUX_APP_ID;

    fn floating(&self) -> &Floating {
        &self.stage.devices.floating
    }

    fn floating_mut(&mut self) -> &mut Floating {
        &mut self.stage.devices.floating
    }

    fn thread_key(&self) -> Option<ServerThread> {
        self.state.thread_key()
    }

    fn card(&self) -> Option<&Player> {
        self.state.card()
    }

    fn in_window(&self, source: &Source) -> bool {
        self.state.in_window(source)
    }

    fn devices(&self) -> Vec<(DeviceKey, Entity<DevicePanel>)> {
        self.stage
            .devices
            .shown
            .iter()
            .map(|shown| (shown.device.clone(), shown.panel.clone()))
            .collect()
    }

    #[cfg(target_os = "macos")]
    fn mac_app(&self) -> Option<&Entity<tern_devices_view::mac_app_panel::MacAppPanel>> {
        self.stage.devices.mac_app.as_ref()
    }

    fn panel_source(&self) -> Option<Source> {
        self.state.screen_in_panel()
    }

    fn composer(&self, cx: &App) -> Rc<Cell<Bounds<Pixels>>> {
        self.stage.conversations.main.read(cx).composer_cell()
    }

    fn place_again(place: WindowPlace, cx: &App) -> WindowPlace {
        let (bounds, display) = window_state::again(place.bounds, place.display, cx);
        WindowPlace { bounds, display }
    }

    fn player_to_panel(&mut self, _: &Source, cx: &mut Context<Self>) {
        if let Some(source) = self.state.card().map(|card| card.source.clone()) {
            self.change_devices(DevicesChange::ToPanel(source), cx);
        }
    }

    fn close_player(&mut self, _: &Source, cx: &mut Context<Self>) {
        self.change_devices(DevicesChange::CloseCard, cx);
    }

    fn toggle_window(&mut self, source: Source, cx: &mut Context<Self>) {
        self.change_devices(DevicesChange::ToggleWindow(source), cx);
    }

    fn window_closed(&mut self, closed: WindowId, cx: &mut Context<Self>) {
        self.change_devices(DevicesChange::WindowClosed(closed), cx);
    }

    fn player_dragged(&mut self, thread: ServerThread, left: Left, cx: &mut Context<Self>) {
        self.change_devices(DevicesChange::Dragged { thread, left }, cx);
    }
}

impl Workspace {
    /// Floats the screen the panel shows, else the thread's device, else
    /// the mirrored Mac app window.
    pub(super) fn float_screen(&mut self, cx: &mut Context<Self>) {
        if let Some(source) = self.floatable(cx) {
            self.change_devices(DevicesChange::Float(source), cx);
        }
    }

    /// What [`Workspace::float_screen`] would float.
    pub(super) fn floatable(&self, cx: &App) -> Option<Source> {
        #[cfg(target_os = "macos")]
        let has_mac_app = (self.stage.devices.mac_app.as_ref())
            .is_some_and(|panel| panel.read(cx).aspect().is_some());
        #[cfg(not(target_os = "macos"))]
        let has_mac_app = {
            let _ = cx;
            false
        };
        self.state.floatable(has_mac_app)
    }
}
