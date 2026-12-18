//! The floating player's ties to the workspace. The player, its card and
//! a screen's separate window are `tern_devices_view::mini_player`; this
//! holds what they read of the workspace and what floating a screen means
//! for the panel's tabs, the work board and the threads' devices.

use std::cell::Cell;
use std::rc::Rc;

use tern_connections::servers::ServerThread;
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::mini_player::{self, Source};
use tern_devices_view::mini_player::Host;
pub(super) use tern_devices_view::mini_player::PlayerDrag;
use tern_work_board::spot::Spot;
use tern_work_board_view::panel::WorkBoardPanel;

use super::*;

#[cfg(test)]
mod tests;

/// The players of the threads and what draws them.
pub(super) type Floating =
    tern_devices_view::mini_player::Floating<ServerThread, ServerKey, WorkBoardPanel>;

impl Host for Workspace {
    type Thread = ServerThread;
    type Server = ServerKey;
    type Board = WorkBoardPanel;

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
            self.servers.active_key()?.clone(),
            self.selected.clone()?,
        ))
    }

    fn device(&self) -> Option<(&str, &Entity<DevicePanel>)> {
        self.device
            .as_ref()
            .map(|(device, panel, _)| (device.as_str(), panel))
    }

    #[cfg(target_os = "macos")]
    fn mac_app(&self) -> Option<&Entity<tern_devices_view::mac_app_panel::MacAppPanel>> {
        self.mac_app.as_ref()
    }

    fn board(&self) -> Option<&Entity<WorkBoardPanel>> {
        self.work_board.as_ref().map(|(panel, _)| panel)
    }

    fn panel_source(&self) -> Option<Source> {
        match self.panel.tabs.active()? {
            PanelTab::Tool(ToolTab::Device) => self
                .device
                .as_ref()
                .map(|(device, _, _)| Source::Device(device.clone())),
            PanelTab::MacApp => Some(Source::MacApp),
            PanelTab::Tool(ToolTab::WorkBoard) => Some(Source::WorkBoard),
            PanelTab::Tool(_)
            | PanelTab::File(_)
            | PanelTab::Files(_)
            | PanelTab::Preview(_)
            | PanelTab::Terminal(_)
            | PanelTab::SideChat(_) => None,
        }
    }

    fn composer(&self, cx: &App) -> Rc<Cell<Bounds<Pixels>>> {
        self.thread_view.read(cx).composer_cell()
    }

    fn board_title(cx: &App) -> SharedString {
        tern_work_board_view::text::t(cx).title.into()
    }

    fn board_close(cx: &App) -> &'static str {
        tern_work_board_view::text::t(cx).close
    }

    fn player_to_panel(&mut self, source: &Source, cx: &mut Context<Self>) {
        if source == &Source::WorkBoard {
            self.move_work_board(Some(Spot::Panel), cx);
            return;
        }
        let Some(thread) = self.thread_key() else {
            return;
        };
        if let Some(source) = self.floating.players.close(&thread) {
            self.panel
                .tabs
                .open(Self::tab_of(&source), &prefs::get(cx).panel_tools);
        }
        cx.notify();
    }

    fn close_player(&mut self, source: &Source, cx: &mut Context<Self>) {
        if source == &Source::WorkBoard {
            self.move_work_board(None, cx);
            return;
        }
        let Some(thread) = self.thread_key() else {
            return;
        };
        if let Some(source) = self.floating.players.close(&thread) {
            self.let_go(&Self::tab_of(&source), cx);
        }
        cx.notify();
    }

    /// There is one such window at a time. The work board's is where the
    /// board shows, so it moves there and back.
    fn toggle_window(&mut self, source: Source, cx: &mut Context<Self>) {
        if source == Source::WorkBoard {
            let to = (!self.in_window(&source)).then_some(Spot::Window);
            self.move_work_board(to, cx);
            return;
        }
        if self.in_window(&source) {
            self.close_window(cx);
            return;
        }
        self.open_window(source, cx);
    }

    /// Forgets the separate window the user closed, unless tern let go of
    /// it already and shows the screen elsewhere, or in a window opened
    /// since. The work board closed so shows nowhere, and goes.
    fn window_closed(&mut self, closed: AnyWindowHandle, cx: &mut Context<Self>) {
        if !self.floating.forget_window(closed) {
            return;
        }
        self.sync_window_label(cx);
        self.sync_work_board(cx);
        cx.notify();
    }
}

impl Workspace {
    /// The tab that shows `source` in the panel.
    fn tab_of(source: &Source) -> PanelTab {
        match source {
            Source::Device(_) => PanelTab::Tool(ToolTab::Device),
            Source::MacApp => PanelTab::MacApp,
            Source::WorkBoard => PanelTab::Tool(ToolTab::WorkBoard),
        }
    }

    /// Floats `source` over the conversation and closes its tab, keeping
    /// what the tab drew, as upstream's device panel floats its device.
    pub(super) fn float(&mut self, source: Source, cx: &mut Context<Self>) {
        if source == Source::WorkBoard {
            self.move_work_board(Some(Spot::Floating), cx);
            return;
        }
        let Some(thread) = self.thread_key() else {
            return;
        };
        if self.screen_of(&source).is_none() {
            return;
        }
        self.panel.tabs.close(&Self::tab_of(&source));
        self.floating.players.open(thread, source);
        cx.notify();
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
        self.selected.as_ref()?;
        let device = self
            .device
            .as_ref()
            .map(|(device, _, _)| Source::Device(device.clone()));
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

    /// Floats the thread's live device as the panel is put away, with the
    /// setting on. Its tab stays for when the panel comes back.
    pub(super) fn float_on_put_away(&mut self, cx: &mut Context<Self>) {
        let (Some(thread), Some((device, _, _))) = (self.thread_key(), &self.device) else {
            return;
        };
        let tab = PanelTab::Tool(ToolTab::Device);
        if mini_player::floats_on_close(prefs::get(cx).auto_float, true)
            && self.panel.tabs.contains(&tab)
        {
            self.floating
                .players
                .open(thread, Source::Device(device.clone()));
        }
    }

    /// Follows the devices `server`'s threads have open: a session opened
    /// since the last snapshot floats with the setting on, as upstream's
    /// agent-opened previews do, and a player whose session ended goes.
    pub(super) fn device_sessions_changed(&mut self, server: &ServerKey, cx: &App) {
        let Some(state) = self.servers.get(server).map(|server| &server.device_state) else {
            return;
        };
        let now: std::collections::HashSet<(ThreadId, String)> = state
            .sessions
            .iter()
            .map(|session| (session.thread_id.clone(), session.device_id.clone()))
            .collect();
        let opened = mini_player::opened(self.floating.sessions.get(server), &now);
        let players = &mut self.floating.players;
        players.close_where(|thread, source| match source {
            Source::Device(device) => {
                &thread.server == server && !now.contains(&(thread.id.clone(), device.clone()))
            }
            Source::MacApp | Source::WorkBoard => false,
        });
        if prefs::get(cx).auto_float {
            // A device the user opened shows in the panel, where they asked.
            let user_devices = &self.user_devices;
            let opened = opened.into_iter().filter(|(thread, device)| {
                !user_devices
                    .iter()
                    .any(|(opened, key)| opened == thread && &key.device_id == device)
            });
            for (thread, device) in opened {
                players.open(
                    ServerThread::new(server.clone(), thread),
                    Source::Device(device),
                );
            }
        }
        self.floating.sessions.insert(server.clone(), now);
    }

    /// Puts away the player of `device` on `thread`, so the panel shows it.
    pub(super) fn unfloat_device(&mut self, thread: &ThreadId, device: &str) {
        self.floating.players.close_where(|floated, source| {
            &floated.id == thread && matches!(source, Source::Device(shown) if shown == device)
        });
    }

    /// Puts away the players of `server`'s threads that are not in
    /// `present` any more.
    pub(super) fn drop_players_of_gone_threads(
        &mut self,
        server: &ServerKey,
        present: &std::collections::HashSet<ThreadId>,
    ) {
        self.floating
            .players
            .close_where(|thread, _| &thread.server == server && !present.contains(&thread.id));
    }
}
