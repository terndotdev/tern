//! What the servers say of their devices, which of them the user opened, and where the
//! devices of a thread show: in tabs of its panel, on its card or in a window of their own.

mod places;

use std::cell::LazyCell;
use std::collections::HashSet;

use tern_connections::servers::{ServerKey, ServerThread};
use tern_core::Instant;
use tern_core::panel::launcher::Surface;
use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::apart::{Apart, ScreenWindow, WindowId};
use tern_devices::mini_player::{self, Left, Player, Source};
use tern_devices::{self as devices, DeviceKey};
use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::ThreadId;

use super::panels::{Slot, TabChange};
use super::{Out, Server, ServerId, State};

/// What becomes of the devices. Where nothing else is said, it is about the thread on screen
/// and does nothing without one.
pub enum DevicesChange {
    /// This server says which devices it has, and which thread has which open.
    Came {
        server: ServerId,
        devices: Box<DeviceServiceState>,
    },
    /// The user picked this one in the list of this thread, whose place its tab takes.
    Picked {
        thread: ThreadId,
        device: DeviceKey,
        /// Whether it was not open there yet. It is the user's then, so that it closes on the
        /// server with its tab.
        opens: bool,
    },
    /// The user goes to the device that they saw last in the panel, else to the one on the
    /// card, else to the list.
    Show,
    /// The user asks for the list, to pick a device from.
    ShowList,
    /// The user has this one come forward in the panel, also off the card. The list shows in
    /// place of one that is not open, until it is back if it restarts on the card.
    ToPanel(Source),
    /// An agent of this thread has its devices come forward in its panel, which is this one.
    ShowForAgent { thread: ThreadId, panel: Slot },
    /// An agent is about to open a tab in this panel.
    AgentOpens(Slot),
    /// The user has this one on the card, off the panel.
    Float(Source),
    /// The user closes what the card shows, as closing its tab would.
    CloseCard,
    /// The user dragged the card of this thread to there.
    Dragged { thread: ServerThread, left: Left },
    /// The user has this one in a window of its own, or closes that where it is there.
    ToggleWindow(Source),
    /// The user closed this window itself, or it could not open.
    WindowClosed(WindowId),
    /// The user closes the tab of this one. One that an agent opened floats in place of that,
    /// as the preferences have it ([`DevicesChange::AutoFloat`]).
    CloseTab(DeviceKey),
    /// The user turned this one off on this thread, so there is nothing left to close.
    TurnedOff {
        thread: ServerThread,
        device: DeviceKey,
    },
    /// The user turned this one off for every thread of the server on screen.
    Stopped(DeviceKey),
    /// The preferences say whether a device floats by itself where the user would not see it
    /// else.
    AutoFloat(bool),
    /// The panel on screen was drawn with the tab that shows now.
    Drawn,
}

/// A device of the thread on screen that something draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawnDevice {
    pub device: DeviceKey,
    /// Whether that is the last of one that closed and may restart.
    pub waits: bool,
}

/// What a server that said nothing of its devices has.
fn nothing_said() -> &'static DeviceServiceState {
    static NOTHING: std::sync::LazyLock<DeviceServiceState> =
        std::sync::LazyLock::new(Default::default);
    &NOTHING
}

/// The devices that `thread` has open.
fn open_on(said: &DeviceServiceState, thread: &ThreadId) -> Vec<DeviceKey> {
    devices::open_on(said, thread)
        .map(DeviceKey::of_session)
        .collect()
}

impl State {
    /// The devices of the server on screen, or `None` while it said nothing of them. That it
    /// has none is something else.
    pub fn devices(&self) -> Option<&DeviceServiceState> {
        self.servers.active()?.devices()
    }

    fn said_of_devices(&self) -> &DeviceServiceState {
        self.devices().unwrap_or(nothing_said())
    }

    /// Whether the user opened `device` on `thread`.
    pub fn user_opened_device(&self, thread: &ThreadId, device: &DeviceKey) -> bool {
        self.window.user_devices().opened(thread, device)
    }

    /// The thread on screen, among every server's.
    pub fn thread_key(&self) -> Option<ServerThread> {
        self.key_on_screen(self.selected()?)
    }

    /// `thread` of the server on screen.
    fn key_on_screen(&self, thread: &ThreadId) -> Option<ServerThread> {
        let server = self.servers.active_key()?;
        Some(ServerThread::new(server.clone(), thread.clone()))
    }

    /// The card over the conversation on screen, also while the panel shows the same and it
    /// is not drawn.
    pub fn card(&self) -> Option<&Player> {
        self.window.screens().cards.get(&self.thread_key()?)
    }

    /// Whether the thread on screen has `source` on its card.
    pub fn floats(&self, source: &Source) -> bool {
        self.card().is_some_and(|card| card.source == *source)
    }

    /// Whether `source` shows in a window of its own.
    pub fn in_window(&self, source: &Source) -> bool {
        self.window.screens().in_window(source)
    }

    /// What the panel on screen shows, unless it is put away, if that is something a card can
    /// show.
    pub fn screen_in_panel(&self) -> Option<Source> {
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

    /// The device of the panel on screen whose tab showed last, whether or not the panel
    /// shows.
    fn last_device(&self) -> Option<DeviceKey> {
        let panel = self.panel();
        panel.device_tabs().last(panel.tabs())
    }

    /// What the user can have on the card: what the panel shows, else the device they saw
    /// last there, else the mirrored Mac app, where `has_mac_app` says that it has a picture.
    pub fn floatable(&self, has_mac_app: bool) -> Option<Source> {
        self.selected()?;
        let mac_app = has_mac_app.then_some(Source::MacApp);
        self.screen_in_panel()
            .or_else(|| self.last_device().map(Source::Device))
            .or(mac_app)
            .filter(|source| !self.floats(source))
    }

    /// Where the user has `surface`, a screen, apart from the panel of `thread`, which is on
    /// the server on screen. It stays there whatever an agent asks for. `None` for one the
    /// panel shows, and where the panel has another device to show.
    pub fn shows_apart(&self, thread: &ThreadId, surface: Surface) -> Option<Apart> {
        let key = self.key_on_screen(thread)?;
        let screens = self.window.screens();
        let card = screens.cards.get(&key).map(|card| &card.source);
        let owner = Owner::Thread(thread.clone());
        let panel = self.panel_of(&owner);
        let (tab, source) = match surface {
            Surface::MacApp => (PanelTab::MacApp, Source::MacApp),
            Surface::Tool(ToolTab::Device) => {
                let device = match card {
                    Some(Source::Device(device)) => device,
                    // The window has what the thread on screen shows.
                    Some(Source::MacApp) | None if *self.panel_owner() == owner => {
                        screens.window_device()?
                    }
                    Some(Source::MacApp) | None => return None,
                };
                let own = self.agents_device(&key, panel);
                if own.is_some_and(|own| own != *device) {
                    return None;
                }
                (device.tab(), Source::Device(device.clone()))
            }
            Surface::Tool(_) | Surface::Browser | Surface::Terminal | Surface::Subagent => {
                return None;
            }
        };
        if card == Some(&source) {
            // The card hides while the panel shows the same screen.
            let in_panel = panel.is_some_and(|panel| panel.tabs().is_active(&tab));
            (!in_panel).then_some(Apart::Card)
        } else {
            screens.in_window(&source).then_some(Apart::Window)
        }
    }

    /// Those that something draws, in the order they came.
    pub(super) fn drawn_devices(&self) -> Vec<DrawnDevice> {
        let thread = self.thread_key();
        let waits = |device: &DeviceKey| {
            let thread = thread.as_ref();
            thread.is_some_and(|thread| self.window.screens().is_waiting(thread, device))
        };
        let drawn = self.on_screen.devices().iter();
        drawn
            .map(|device| DrawnDevice {
                device: device.clone(),
                waits: waits(device),
            })
            .collect()
    }

    /// The window of a screen, also while it is closed until its device is back.
    pub(super) fn screen_window(&self) -> Option<ScreenWindow> {
        self.window.screens().window().cloned()
    }

    /// Whether something mirrors another Mac app's window: one for every thread, while a tab,
    /// a card or a window of its own shows it, and until the user closes its tab or its card.
    pub(super) fn mirrors_mac_app(&self) -> bool {
        self.window.mirrors_mac_app()
    }

    pub(super) fn change_devices(&mut self, change: DevicesChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        match change {
            DevicesChange::Came { server, devices } => self.devices_came(server, *devices, now),
            DevicesChange::Picked {
                thread,
                device,
                opens,
            } => {
                if opens {
                    self.window.user_devices_mut().open(&thread, &device);
                }
                self.pick_device(&thread, &device, &mut out);
            }
            DevicesChange::Show => {
                let on_card = || match &self.card()?.source {
                    Source::Device(device) => Some(device.clone()),
                    Source::MacApp => None,
                };
                match self.last_device().or_else(on_card) {
                    Some(device) => self.show_device(&device, &mut out),
                    None => self.show_device_list(&mut out),
                }
            }
            DevicesChange::ShowList => self.show_device_list(&mut out),
            DevicesChange::ToPanel(Source::Device(device)) => self.show_device(&device, &mut out),
            DevicesChange::ToPanel(Source::MacApp) => {
                if let Some(thread) = self.thread_key() {
                    self.window.screens_mut().cards.close(&thread);
                    self.change_tab_here(TabChange::Open(PanelTab::MacApp));
                }
            }
            DevicesChange::ShowForAgent { thread, panel } => {
                self.show_for_agent(&thread, panel, &mut out);
            }
            DevicesChange::AgentOpens(panel) => self.let_go_of_kept(panel),
            DevicesChange::Float(source) => self.float(source),
            DevicesChange::CloseCard => match self.card().map(|card| card.source.clone()) {
                Some(Source::Device(device)) => self.close_device(&device, &mut out),
                Some(Source::MacApp) => {
                    if let Some(thread) = self.thread_key() {
                        self.window.screens_mut().cards.close(&thread);
                    }
                    self.close_everywhere(&PanelTab::MacApp);
                }
                None => {}
            },
            DevicesChange::Dragged { thread, left } => {
                self.window.screens_mut().cards.place(&thread, left);
            }
            DevicesChange::ToggleWindow(source) => {
                if self.in_window(&source) {
                    self.close_waiting_device();
                    self.window.screens_mut().close_window();
                } else if self.is_drawn(&source) {
                    self.window.screens_mut().open_window(source);
                }
                self.follow_devices();
            }
            DevicesChange::WindowClosed(id) => {
                let window = self.window.screens().window();
                if window.is_some_and(|window| window.id == id) {
                    self.close_waiting_device();
                    self.window.screens_mut().close_window();
                    self.follow_devices();
                }
            }
            DevicesChange::CloseTab(device) => {
                if self.floats_on_close(&device) {
                    self.float(Source::Device(device));
                } else {
                    self.close_device(&device, &mut out);
                }
            }
            DevicesChange::TurnedOff { thread, device } => {
                self.device_turned_off(&thread, &device, &mut out);
            }
            DevicesChange::Stopped(device) => {
                if let Some(server) = self.servers.active_key() {
                    let cards = &mut self.window.screens_mut().cards;
                    cards.unfloat(&device, |thread| thread.server == *server);
                    self.close_window_of(&device);
                    self.follow_devices();
                }
            }
            DevicesChange::AutoFloat(on) => self.window.set_auto_float(on),
            DevicesChange::Drawn => {
                let panel = self.on_screen.panels_mut().shown_mut();
                let (tabs, devices) = panel.tabs_and_devices();
                devices.note_shown(tabs);
            }
        }
        out
    }

    /// Follows the devices that the threads of `server` have open. What the user made of each
    /// stays as it is: a card or the window keeps its device, also through a restart, and one
    /// they closed stays closed. A device opened since the last word floats with the setting
    /// on, as upstream's agent-opened previews do, where nothing of the thread is on its card
    /// or in the window.
    fn devices_came(&mut self, server: ServerId, said: DeviceServiceState, now: Instant) {
        let Some(key) = self.key_of(server).cloned() else {
            return;
        };
        self.window.user_devices_mut().follow(&said);
        let active = self.servers.is_active(&key);
        let on_screen = self.selected().filter(|_| active).cloned();
        let opened = self.window.screens_mut().follow(
            key.clone(),
            &said,
            |thread| (thread.server == key).then_some(&thread.id),
            on_screen.as_ref(),
            now,
        );
        if let Some(server) = self.server_mut(server) {
            server.take_devices(said);
        }
        for (thread, device) in opened {
            self.offer_to_float(&key, thread, device, on_screen.as_ref());
        }
        if active {
            self.follow_devices();
        }
    }

    /// Floats `device`, which opened on `thread` of `server`, if the setting is on and the
    /// user does not see it otherwise.
    fn offer_to_float(
        &mut self,
        server: &ServerKey,
        thread: ThreadId,
        device: DeviceKey,
        on_screen: Option<&ThreadId>,
    ) {
        // One the user opened or brought back to the panel shows there, where they asked.
        let mut in_panel = self.user_opened_device(&thread, &device);
        if self.servers.is_active(server) {
            let said = self.servers.active().and_then(Server::devices);
            let panels = self.on_screen.panels_mut();
            if let (Some(panel), Some(said)) = (panels.of_mut(&Owner::Thread(thread.clone())), said)
            {
                let (_, devices) = panel.tabs_and_devices();
                devices.know_again(&thread, said);
                in_panel |= devices.is_wanted(&device);
            }
        }
        let screens = self.window.screens();
        let in_window = on_screen == Some(&thread) && screens.window_is_taken();
        if self.window.auto_float() && !in_panel && !in_window {
            let thread = ServerThread::new(server.clone(), thread);
            self.window.screens_mut().cards.offer(thread, device);
        }
    }

    /// Floats the device whose tab showed last as the panel on screen is put away, with the
    /// setting on, unless something floats already. Its tab stays for when the panel comes
    /// back.
    pub(super) fn float_on_put_away(&mut self) {
        if let (Some(thread), Some(device)) = (self.thread_key(), self.last_device())
            && mini_player::floats_on_close(self.window.auto_float(), true)
        {
            self.change_known(self.panel().slot(), |devices| devices.keep(device.clone()));
            self.window.screens_mut().cards.offer(thread, device);
        }
    }

    /// Another thread comes on screen, or none, with a panel of its own.
    pub(super) fn devices_moved(&mut self) {
        self.window.screens_mut().leave_thread();
        self.follow_devices();
    }

    /// Ends the waits for devices that are over by `now`.
    pub(super) fn end_device_waits(&mut self, now: Instant) {
        if self.window.screens_mut().end_waits(now) {
            self.follow_devices();
        }
    }

    /// Mirrors another Mac app no longer, as the user closed its tab or its card, which are of
    /// one for every thread. Its window closes with them.
    pub(super) fn close_mac_app(&mut self) {
        self.window.mirror_mac_app(false);
        if self.in_window(&Source::MacApp) {
            self.window.screens_mut().close_window();
        }
    }

    /// Closes the window, as the start screen takes the place of all.
    pub(super) fn close_screen_window(&mut self) {
        self.window.screens_mut().close_window();
    }

    /// Puts away the cards of the threads of `server` that it no longer lists. A subagent's
    /// thread on screen is there also where it does not list it.
    pub(super) fn drop_cards_of_gone_threads(&mut self, server: &ServerKey) {
        let Some(shell) = self.servers.get(server).map(Server::shell) else {
            return;
        };
        if !shell.synchronized {
            return;
        }
        let unlisted = self.unlisted_title().and(self.selected()).cloned();
        // Few threads have a card, and mostly none.
        let listed: LazyCell<HashSet<&ThreadId>, _> =
            LazyCell::new(|| shell.threads.iter().map(|row| &row.id).collect());
        self.window.screens_mut().cards.forget_threads(|thread| {
            thread.server == *server
                && !listed.contains(&thread.id)
                && unlisted.as_ref() != Some(&thread.id)
        });
    }

    /// Lets go of the mirrored Mac app once no panel, card or window shows it.
    pub(super) fn follow_mac_app(&mut self) {
        if !self.mirrors_mac_app() {
            return;
        }
        let in_tab = self
            .panels()
            .any(|(_, panel)| panel.tabs().contains(&PanelTab::MacApp));
        let screens = self.window.screens();
        let shows = in_tab
            || screens.cards.floats_anywhere(&Source::MacApp)
            || screens.in_window(&Source::MacApp);
        self.window.mirror_mac_app(shows);
    }
}
