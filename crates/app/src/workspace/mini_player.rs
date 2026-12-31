//! The floating player's ties to the workspace. The player, its card and
//! a screen's separate window are `tern_devices_view::mini_player`; this
//! holds what they read of the workspace and what floating a screen means
//! for the panel's tabs and the threads' devices.

use std::cell::Cell;
use std::rc::Rc;

use tern_connections::servers::ServerThread;
use tern_core::panel::PanelTab;
use tern_core::panel::owners::Owner;
use tern_devices::DeviceKey;
use tern_devices::mini_player::{self, Source};
use tern_devices::seat::RESTART_WAIT;
pub(super) use tern_devices_view::mini_player::PlayerDrag;
use tern_devices_view::mini_player::{Host, WindowPlace};

use super::*;
use crate::state::{DeviceChange, TabChange};
use crate::window_state;

#[cfg(test)]
mod tests;

/// The players of the threads and what draws them.
pub(super) type Floating = tern_devices_view::mini_player::Floating<ServerThread, ServerKey>;

impl Host for Workspace {
    type Thread = ServerThread;
    type Server = ServerKey;

    #[cfg(target_os = "linux")]
    const LINUX_APP_ID: &'static str = crate::LINUX_APP_ID;

    fn floating(&self) -> &Floating {
        &self.floating
    }

    fn floating_mut(&mut self) -> &mut Floating {
        &mut self.floating
    }

    /// The thread on screen, among every server's.
    fn thread_key(&self) -> Option<ServerThread> {
        Some(ServerThread::new(
            self.servers().active_key()?.clone(),
            self.state.selected().cloned()?,
        ))
    }

    fn devices(&self) -> Vec<(DeviceKey, Entity<DevicePanel>)> {
        self.device
            .iter()
            .map(|shown| (shown.device.clone(), shown.panel.clone()))
            .collect()
    }

    #[cfg(target_os = "macos")]
    fn mac_app(&self) -> Option<&Entity<tern_devices_view::mac_app_panel::MacAppPanel>> {
        self.mac_app.as_ref()
    }

    fn panel_source(&self) -> Option<Source> {
        match self.panel().tabs().active()? {
            tab @ PanelTab::Device { .. } => DeviceKey::of_tab(tab).map(Source::Device),
            PanelTab::MacApp => Some(Source::MacApp),
            PanelTab::Tool(_)
            | PanelTab::File(_)
            | PanelTab::Files(_)
            | PanelTab::Preview(_)
            | PanelTab::Terminal(_)
            | PanelTab::SideChat(_)
            | PanelTab::Subagent(_)
            | PanelTab::NewSubagent => None,
        }
    }

    fn composer(&self, cx: &App) -> Rc<Cell<Bounds<Pixels>>> {
        self.stage.conversations.main.read(cx).composer_cell()
    }

    fn place_again(place: WindowPlace, cx: &App) -> WindowPlace {
        let (bounds, display) = window_state::again(place.bounds, place.display, cx);
        WindowPlace { bounds, display }
    }

    fn player_to_panel(&mut self, _: &Source, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        let shown = self.floating.players.get(&thread);
        match shown.map(|player| player.source.clone()) {
            Some(Source::Device(device)) => self.show_device(&device, cx),
            Some(Source::MacApp) => {
                self.floating.players.close(&thread);
                self.open_tab(self.panel().slot(), PanelTab::MacApp, cx);
            }
            None => {}
        }
        cx.notify();
    }

    fn close_player(&mut self, _: &Source, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        let shown = self.floating.players.get(&thread);
        match shown.map(|player| player.source.clone()) {
            // A panel put away with the device's tab lets go of that too.
            Some(Source::Device(device)) if self.panel().tabs().contains(&device.tab()) => {
                self.let_go(&device.tab(), cx);
            }
            Some(Source::Device(device)) => {
                self.put_away_device(&device, true, cx);
                self.follow_devices(cx);
            }
            Some(Source::MacApp) => {
                self.floating.players.close(&thread);
                self.let_go(&PanelTab::MacApp, cx);
            }
            None => {}
        }
        cx.notify();
    }

    /// There is one such window at a time.
    fn toggle_window(&mut self, source: Source, cx: &mut Context<Self>) {
        if self.in_window(&source) {
            self.put_away_waiting_window();
            self.close_window(cx);
        } else {
            self.open_window(source, cx);
        }
        self.follow_devices(cx);
    }

    /// Forgets the separate window the user closed, unless tern let go of
    /// it already and shows the screen elsewhere, or in a window opened
    /// since.
    fn window_closed(&mut self, closed: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.floating.window() == Some(closed) {
            self.put_away_waiting_window();
        }
        if !self.floating.forget_window(closed) {
            return;
        }
        self.sync_window_label(cx);
        self.follow_devices(cx);
    }
}

impl Workspace {
    /// Floats `source` over the conversation and closes its tab, keeping
    /// what the tab drew, as upstream's device panel floats its device. A
    /// device it takes the card from goes to the panel, in its tab's place.
    pub(super) fn float(&mut self, source: Source, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        if self.screen_of(&source).is_none() {
            return;
        }
        let slot = self.panel().slot();
        match &source {
            Source::MacApp => {
                self.change_tabs(slot, TabChange::Close(PanelTab::MacApp), cx);
            }
            // One that may restart is not there to float.
            Source::Device(device) if self.floating.is_waiting(&thread, device) => return,
            Source::Device(device) => {
                self.change_devices(slot, DeviceChange::Forget(device.clone()), cx);
                let change = match self.floating.players.get(&thread).map(|card| &card.source) {
                    Some(Source::Device(before)) if before != device => TabChange::Replace {
                        old: device.tab(),
                        new: before.tab(),
                    },
                    _ => TabChange::Close(device.tab()),
                };
                self.change_tabs(slot, change, cx);
            }
        }
        self.floating.players.open(thread, source);
        self.follow_devices(cx);
    }

    /// Whether the window that shows a device which may restart is all there
    /// is of it. The user closes the device with it then, so it does not
    /// float as it comes back.
    fn put_away_waiting_window(&mut self) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        if let Some(device) = self.floating.window_device().cloned()
            && self.floating.is_waiting(&thread, &device)
            && !self.floats_now(&Source::Device(device.clone()))
        {
            self.floating.put_away(thread, device, false);
        }
    }

    /// Floats the screen the panel shows, else the thread's device, else
    /// the mirrored Mac app window.
    pub(super) fn float_screen(&mut self, cx: &mut Context<Self>) {
        if let Some(source) = self.floatable(cx) {
            self.float(source, cx);
        }
    }

    /// What [`Workspace::float_screen`] would float.
    pub(super) fn floatable(&self, cx: &App) -> Option<Source> {
        self.state.selected()?;
        let device = self.last_device().map(Source::Device);
        #[cfg(target_os = "macos")]
        let mac_app = self
            .mac_app
            .as_ref()
            .filter(|panel| panel.read(cx).aspect().is_some())
            .map(|_| Source::MacApp);
        #[cfg(not(target_os = "macos"))]
        let mac_app = {
            let _ = cx;
            None
        };
        self.panel_source()
            .or(device)
            .or(mac_app)
            .filter(|source| !self.floats_now(source))
    }

    /// Floats the device whose tab showed last as the panel is put away, with
    /// the setting on, unless something floats already. Its tab stays for when
    /// the panel comes back.
    pub(super) fn float_on_put_away(&mut self, cx: &mut Context<Self>) {
        if let (Some(thread), Some(device)) = (self.thread_key(), self.last_device())
            && mini_player::floats_on_close(prefs::get(cx).auto_float, true)
        {
            let keep = DeviceChange::Keep(device.clone());
            self.change_devices(self.panel().slot(), keep, cx);
            self.floating.players.offer(thread, device);
        }
    }

    /// Follows the devices `server`'s threads have open. What the user made
    /// of each stays as it is: a card or a window keeps its device, also
    /// through a restart, and one they closed stays closed. A device opened
    /// since the last snapshot floats with the setting on, as upstream's
    /// agent-opened previews do, where nothing of the thread is on a card or
    /// in the window.
    pub(super) fn device_sessions_changed(&mut self, server: &ServerKey, cx: &mut Context<Self>) {
        let run = self.servers().get(server).and_then(|at| self.runs.of(at));
        let Some(devices) = run.map(|run| run.old.device_state.clone()) else {
            return;
        };
        let now: std::collections::HashSet<(ThreadId, DeviceKey)> = devices
            .sessions
            .iter()
            .map(|session| (session.thread_id.clone(), DeviceKey::of_session(session)))
            .collect();
        let opened = mini_player::opened(self.floating.sessions.get(server), &now);
        let on_screen = self.thread_key().filter(|thread| &thread.server == server);
        self.user_devices.follow(&devices);
        let floating = &mut self.floating;
        let mut waits = floating.players.follow(&devices, |thread: &ServerThread| {
            (&thread.server == server).then_some(&thread.id)
        });
        if let Some(thread) = &on_screen {
            waits.extend(floating.follow_window(&thread.id, &devices));
        }
        let active = self.servers().is_active(server);
        for (thread, device) in opened {
            // One the user opened or brought back to the panel shows there,
            // where they asked.
            let mut in_panel = self.user_devices.opened(&thread, &device);
            let owner = Owner::Thread(thread.clone());
            let panel = self.state.panel_of(&owner).filter(|_| active);
            if let Some(slot) = panel.map(state::Panel::slot) {
                let again = DeviceChange::KnowAgain {
                    thread: thread.clone(),
                    now: Box::new(devices.clone()),
                };
                self.change_devices(slot, again, cx);
                let panel = self.state.panel_at(slot);
                in_panel |= panel.is_some_and(|panel| panel.device_tabs().is_wanted(&device));
            }
            let thread = ServerThread::new(server.clone(), thread);
            let in_window = on_screen.as_ref() == Some(&thread) && self.floating.window_is_taken();
            if prefs::get(cx).auto_float && !in_panel && !in_window {
                self.floating.players.offer(thread, device);
            }
        }
        self.floating.sessions.insert(server.clone(), now);
        for wait in waits {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RESTART_WAIT).await;
                // Once the window is gone nothing waits.
                let _ = this.update(cx, |this, cx| {
                    if this.floating.give_up(wait) {
                        this.follow_devices(cx);
                    }
                });
            })
            .detach();
        }
    }

    /// Puts away the players of `server`'s threads that are not in
    /// `present` any more. A subagent's thread on screen is there also where
    /// the server does not list it.
    pub(super) fn drop_players_of_gone_threads(
        &mut self,
        server: &ServerKey,
        present: &std::collections::HashSet<ThreadId>,
    ) {
        let unlisted = self.state.unlisted_title().is_some().then_some(());
        let unlisted = unlisted.and(self.state.selected());
        self.floating.players.forget_threads(|thread| {
            &thread.server == server
                && !present.contains(&thread.id)
                && unlisted != Some(&thread.id)
        });
    }
}
