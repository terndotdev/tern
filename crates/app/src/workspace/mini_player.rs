//! The floating player's ties to the workspace. The card over the conversation and a screen's
//! separate window are drawn by `tern_devices_view::mini_player`, which is given what the
//! state says of them and asks what the user asks there.

use tern_connections::servers::ServerThread;
use tern_devices::apart::ScreenWindow;
use tern_devices::mini_player::{self, Left, Source};
pub(super) use tern_devices_view::mini_player::PlayerDrag;
use tern_devices_view::mini_player::{Ask, CardShown, MiniPlayer, Opening, Screen, WindowPlace};

use super::*;
use crate::state::DevicesChange;
use crate::window_state;

#[cfg(test)]
mod tests;

/// Draws the card of the thread on screen and the separate window.
pub(super) type Player = MiniPlayer<ServerThread>;

impl Workspace {
    /// The conversation area with the card over it.
    pub(super) fn with_player(&mut self, main: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let card = self.state.card();
        let has_card = card.is_some();
        let in_panel = self.state.screen_in_panel();
        let shown = card.filter(|card| mini_player::shows(Some(&card.source), in_panel.as_ref()));
        let shown = shown.and_then(|card| {
            Some(CardShown {
                thread: self.state.thread_key()?,
                player: card.clone(),
                screen: self.stage.devices.screen_of(&card.source)?,
                in_window: self.state.in_window(&card.source),
            })
        });
        let asks = self.sending(|ask| ask, Self::take_player_ask, cx);
        let player = &mut self.stage.devices.player;
        player.draw(main, shown, has_card, &asks, cx.entity_id(), cx)
    }

    fn take_player_ask(&mut self, ask: Ask<ServerThread>, _: &mut Window, cx: &mut Context<Self>) {
        let change = match ask {
            Ask::Drag(press) => {
                self.stage.devices.player.press(press);
                // Another card can have come since that one was drawn.
                return self.end_drag_of_gone(cx);
            }
            Ask::ToPanel => match self.state.card() {
                Some(card) => DevicesChange::ToPanel(card.source.clone()),
                None => return,
            },
            Ask::ToggleWindow(source) => DevicesChange::ToggleWindow(source),
            Ask::Close => DevicesChange::CloseCard,
            Ask::WindowClosed(id) => {
                self.stage.devices.player.window_closed(id);
                DevicesChange::WindowClosed(id)
            }
        };
        self.change_devices(change, cx);
    }

    /// Has the separate window of a screen be as `wanted` says, and the menus of the screens
    /// offer to close it.
    pub(super) fn keep_screen_window(
        &mut self,
        wanted: Option<&ScreenWindow>,
        cx: &mut Context<Self>,
    ) {
        let devices = &mut self.stage.devices;
        let screen = wanted.and_then(|wanted| devices.screen_of(&wanted.source));
        let opens = devices.player.keep_window(wanted, screen.as_ref(), cx);
        for (source, screen) in devices.screens() {
            screen.set_in_window(self.state.in_window(&source), cx);
        }
        if let (true, Some(wanted), Some(screen)) = (opens, wanted, screen) {
            let asks = self.sending(|ask| ask, Self::take_player_ask, cx);
            let opening = Opening {
                id: wanted.id,
                screen,
                place_again: |place, cx| {
                    let (bounds, display) = window_state::again(place.bounds, place.display, cx);
                    WindowPlace { bounds, display }
                },
                #[cfg(target_os = "linux")]
                app_id: crate::LINUX_APP_ID,
            };
            if !self.stage.devices.player.open_window(opening, asks, cx) {
                self.change_devices(DevicesChange::WindowClosed(wanted.id), cx);
            }
        }
    }

    /// Follows a drag on the card to where the pointer is.
    pub(super) fn drag_player(&mut self, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        if self.stage.devices.player.drag(pointer) {
            cx.notify();
        }
    }

    /// Ends a drag on the card, wherever the pointer is.
    pub(super) fn end_player_drag(&mut self, cx: &mut Context<Self>) {
        let card = self.state.card();
        let devices = &mut self.stage.devices;
        let screen = card.and_then(|card| devices.screen_of(&card.source));
        let left = devices.player.end_drag(card, screen.as_ref(), cx);
        self.place_card(left, cx);
        cx.notify();
    }

    /// Ends a drag on a card that is gone or shows something else by now.
    pub(super) fn end_drag_of_gone(&mut self, cx: &mut Context<Self>) {
        let thread = self.state.thread_key();
        let card = self.state.card().map(|card| &card.source);
        let left = (self.stage.devices.player).end_drag_of_gone(thread.as_ref().zip(card));
        self.place_card(left, cx);
    }

    fn place_card(&mut self, left: Option<(ServerThread, Left)>, cx: &mut Context<Self>) {
        if let Some((thread, left)) = left {
            self.change_devices(DevicesChange::Dragged { thread, left }, cx);
        }
    }

    /// Floats the screen the panel shows, else the thread's device, else
    /// the mirrored Mac app window.
    pub(super) fn float_screen(&mut self, cx: &mut Context<Self>) {
        if let Some(source) = self.floatable(cx) {
            self.change_devices(DevicesChange::Float(source), cx);
        }
    }

    /// What [`Workspace::float_screen`] would float.
    pub(super) fn floatable(&self, cx: &App) -> Option<Source> {
        let mac_app = self.stage.devices.screen_of(&Source::MacApp);
        let has_picture = |screen: &Screen| screen.aspect(cx).is_some();
        self.state
            .floatable(mac_app.as_ref().is_some_and(has_picture))
    }
}
