//! Where the devices of a thread show, and how they move between the tabs of its panel, its
//! card and the window.

use tern_connections::servers::ServerThread;
use tern_core::panel::PanelTab;
use tern_core::panel::owners::Owner;
use tern_devices::DeviceKey;
use tern_devices::apart::CardAct;
use tern_devices::device_tabs::{self, Known, LIST, TOOLS};
use tern_devices::mini_player::{self, Source};
use tern_protocol::device::DeviceCloseInput;
use tern_protocol::ids::ThreadId;

use super::super::panels::{Slot, TabChange};
use super::super::{Effect, Out, Panel, Request, Server, State};
use super::open_on;

impl State {
    /// Gives the devices of the thread on screen their tabs, and has each drawn that shows in
    /// one, on the card or in the window. It follows what the agent or the user opens, closes
    /// or turns, and where the user goes.
    ///
    /// The tabs come first. A thread that the window goes to has its panel before its devices
    /// have their tabs there, and one that the thread before has open too goes on being drawn
    /// with its picture.
    pub(super) fn follow_devices(&mut self) {
        let mut shown = Vec::new();
        let mut open = Vec::new();
        if let Some(thread) = self.thread_key() {
            self.follow_device_tabs(self.panel().slot(), &thread);
            open = open_on(self.said_of_devices(), &thread.id);
            shown.extend(device_tabs::in_tabs(self.panel().tabs()));
            if let Some(Source::Device(device)) = self.card().map(|card| &card.source) {
                shown.push(device.clone());
            }
            // The window belongs to the thread that was on screen as it opened, so on another
            // one it counts only for a device that one has too.
            let screens = self.window.screens();
            let window = screens
                .window_device()
                .filter(|device| open.contains(device) || screens.is_waiting(&thread, device));
            shown.extend(window.cloned());
        }
        let drawn = self.on_screen.devices_mut();
        // One that may restart keeps what drew it, with the last picture.
        drawn.retain(|device| shown.contains(device));
        for device in shown {
            if open.contains(&device) && !drawn.contains(&device) {
                drawn.push(device);
            }
        }
        let (drawn, mirrors) = (self.on_screen.devices(), self.window.mirrors_mac_app());
        self.window
            .screens_mut()
            .settle_window(|source| match source {
                Source::Device(device) => drawn.contains(device),
                Source::MacApp => mirrors,
            });
    }

    /// Whether something draws `source`, so that it can show elsewhere too.
    pub(super) fn is_drawn(&self, source: &Source) -> bool {
        match source {
            Source::Device(device) => self.on_screen.devices().contains(device),
            Source::MacApp => self.mirrors_mac_app(),
        }
    }

    /// The devices that `panel`, of the active server's `thread`, has tabs for: those that
    /// are open and neither closed by the user nor on the thread's card. One on the card
    /// keeps the tab it had as the panel was put away, and one in the window its tab while it
    /// may restart.
    fn tab_devices_of(&self, thread: &ServerThread, panel: Option<&Panel>) -> Vec<DeviceKey> {
        let screens = self.window.screens();
        let mut of_tabs = open_on(self.said_of_devices(), &thread.id);
        let in_tabs = panel.into_iter();
        let in_tabs = in_tabs.flat_map(|panel| device_tabs::in_tabs(panel.tabs()));
        let waiting: Vec<_> = in_tabs
            .filter(|device| !of_tabs.contains(device) && screens.is_waiting(thread, device))
            .collect();
        of_tabs.extend(waiting);
        let keeps = |device: &DeviceKey| {
            panel.is_some_and(|panel| {
                panel.device_tabs().kept() == Some(device) && panel.tabs().contains(&device.tab())
            })
        };
        of_tabs.retain(|device| {
            let floats = || {
                screens
                    .cards
                    .floats(thread, &Source::Device(device.clone()))
            };
            !screens.cards.is_put_away(thread, device) && (!floats() || keeps(device))
        });
        of_tabs
    }

    /// Gives the devices of the active server's `thread` their tabs in the panel at `slot`,
    /// which is that thread's. While something of the thread is on its card or in the window,
    /// a panel that is put away stays so, with the tabs in it.
    fn follow_device_tabs(&mut self, slot: Slot, thread: &ServerThread) {
        let devices = self.tab_devices_of(thread, self.panel_at(slot));
        let screens = self.window.screens();
        // The window has what the thread on screen shows.
        let in_window = self.selected() == Some(&thread.id) && screens.window_is_taken();
        let may_show_panel = !in_window && !screens.cards.is_taken(thread);
        let hidden = self.window.panel_prefs().hidden;
        let users = self.window.user_devices();
        let panels = self.on_screen.panels_mut();
        let panel = panels.of_mut(&Owner::Thread(thread.id.clone()));
        if let Some(panel) = panel.filter(|panel| panel.slot() == slot) {
            let (tabs, known) = panel.tabs_and_devices();
            let opening = device_tabs::Opening {
                layout: &hidden,
                may_show_panel,
            };
            known.follow(tabs, &devices, opening, |device| {
                users.opened(&thread.id, device)
            });
            // After the devices, so that a panel with nothing else stays open for the one
            // that comes back from the card.
            known.follow_tools(tabs, |device| {
                let source = Source::Device(device.clone());
                screens.cards.floats(thread, &source)
            });
        }
    }

    /// Shows the tools of `device`, which is on the card, in their tab, or closes that where
    /// it shows them.
    fn toggle_tools(&mut self, thread: &ServerThread, device: DeviceKey) {
        if self.shows_tools(&Source::Device(device.clone())) {
            self.change_tab_here(TabChange::Close(TOOLS));
            return;
        }
        let (known, _) = self.known_here(thread, &device);
        self.let_go_of_kept(self.panel().slot());
        let hidden = self.window.panel_prefs().hidden;
        let panel = self.on_screen.panels_mut().shown_mut();
        let (tabs, devices) = panel.tabs_and_devices();
        devices.show_tools(known, tabs, &hidden);
    }

    /// What is known of `device` of `thread`, the one on screen, and whether it restarts on
    /// the card, which says it then.
    fn known_here(&self, thread: &ServerThread, device: &DeviceKey) -> (Known, bool) {
        let source = Source::Device(device.clone());
        let card = self.card().filter(|card| card.source == source);
        match card.filter(|card| card.is_waiting()) {
            Some(card) => (Known::restarting(device, card), true),
            None => (Known::of(device, &thread.id, self.said_of_devices()), false),
        }
    }

    /// The device that an agent of `thread` gets to see in its `panel`, if that has one yet:
    /// the one whose tab showed last, else the last the panel gets a tab for.
    pub(super) fn agents_device(
        &self,
        thread: &ServerThread,
        panel: Option<&Panel>,
    ) -> Option<DeviceKey> {
        let mut devices = self.tab_devices_of(thread, panel);
        let last = panel.and_then(|panel| panel.device_tabs().last(panel.tabs()));
        last.filter(|last| devices.contains(last))
            .or_else(|| devices.pop())
    }

    /// Changes the tabs of the panel on screen.
    pub(super) fn change_tab_here(&mut self, change: TabChange) {
        let hidden = self.window.panel_prefs().hidden;
        self.on_screen
            .panels_mut()
            .shown_mut()
            .change(change, &hidden);
    }

    fn change_tab(&mut self, slot: Slot, change: TabChange) {
        let hidden = self.window.panel_prefs().hidden;
        if let Some(panel) = self.panel_mut(slot) {
            panel.change(change, &hidden);
        }
    }

    /// What `slot` knows of its devices takes `change`.
    pub(super) fn change_known(
        &mut self,
        slot: Slot,
        change: impl FnOnce(&mut device_tabs::DeviceTabs),
    ) {
        if let Some(panel) = self.panel_mut(slot) {
            change(panel.tabs_and_devices().1);
        }
    }

    pub(super) fn show_device_list(&mut self, out: &mut Out) {
        self.change_tab_here(TabChange::Open(LIST));
        out.effects.push(Effect::DeviceListShown);
    }

    /// Brings `device` forward in the panel on screen, at the user's wish, also off the card.
    pub(super) fn show_device(&mut self, device: &DeviceKey, out: &mut Out) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        let (known, restarts) = self.known_here(&thread, device);
        let cards = &mut self.window.screens_mut().cards;
        cards.unfloat(device, |floated| *floated == thread);
        let slot = self.panel().slot();
        self.change_known(slot, |devices| devices.want(known, restarts));
        self.follow_devices();
        if self.panel().tabs().contains(&device.tab()) {
            self.change_tab_here(TabChange::Activate(device.tab()));
        } else {
            if !restarts {
                self.change_known(slot, |devices| devices.forget(device));
            }
            self.show_device_list(out);
        }
    }

    /// Does what the user asks by a button on the card of `thread`, the one on screen, which
    /// shows `source`.
    pub(super) fn act_on_card(
        &mut self,
        thread: &ServerThread,
        source: Source,
        act: CardAct,
        out: &mut Out,
    ) {
        match (act, source) {
            (CardAct::ToPanel, Source::Device(device)) => self.show_device(&device, out),
            (CardAct::ToPanel, Source::MacApp) => {
                self.window.screens_mut().cards.close(thread);
                self.change_tab_here(TabChange::Open(PanelTab::MacApp));
            }
            (CardAct::ToggleWindow, source) => self.toggle_window(source),
            (CardAct::ToggleTools, Source::Device(device)) => self.toggle_tools(thread, device),
            // A mirrored window has no tools.
            (CardAct::ToggleTools, Source::MacApp) => {}
            (CardAct::Close, Source::Device(device)) => self.close_device(&device, out),
            (CardAct::Close, Source::MacApp) => {
                self.window.screens_mut().cards.close(thread);
                self.close_everywhere(&PanelTab::MacApp);
            }
        }
    }

    /// Shows `source` in a window of its own, or closes that where it is there.
    pub(super) fn toggle_window(&mut self, source: Source) {
        if self.in_window(&source) {
            self.close_waiting_device();
            self.window.screens_mut().close_window();
        } else if self.is_drawn(&source) {
            self.window.screens_mut().open_window(source);
        }
        self.follow_devices();
    }

    pub(super) fn show_for_agent(&mut self, thread: &ThreadId, slot: Slot, out: &mut Out) {
        let Some(key) = self.key_on_screen(thread) else {
            return;
        };
        self.follow_device_tabs(slot, &key);
        if let Some(device) = self.agents_device(&key, self.panel_at(slot)) {
            self.change_tab(slot, TabChange::Open(device.tab()));
        } else if self.selected() == Some(thread) {
            self.show_device_list(out);
        } else {
            // It is told its devices as the thread comes back.
            self.change_tab(slot, TabChange::Open(LIST));
        }
    }

    /// Lets go of the tab that the panel at `slot` keeps for the device on the card. It is
    /// there for when the user brings the panel back, and would come forward, off the card, as
    /// a tab beside it closes.
    pub(super) fn let_go_of_kept(&mut self, slot: Slot) {
        let (Some(Owner::Thread(thread)), Some(panel)) = (self.owner_at(slot), self.panel_at(slot))
        else {
            return;
        };
        let kept = panel.device_tabs().kept();
        let Some(device) = kept.filter(|device| !panel.tabs().is_active(&device.tab())) else {
            return;
        };
        let source = Source::Device(device.clone());
        let cards = &self.window.screens().cards;
        let floats =
            (self.key_on_screen(thread)).is_some_and(|thread| cards.floats(&thread, &source));
        let tab = device.tab();
        self.change_known(slot, device_tabs::DeviceTabs::stop_keeping);
        if floats {
            self.change_tab(slot, TabChange::Close(tab));
        }
    }

    pub(super) fn pick_device(&mut self, thread: &ThreadId, device: &DeviceKey, out: &mut Out) {
        if let Some(key) = self.key_on_screen(thread) {
            let cards = &mut self.window.screens_mut().cards;
            cards.bring_back(&key, device);
            // It may float, also since the state with its session came first.
            cards.unfloat(device, |floated| *floated == key);
        }
        // It may open after the user left the thread.
        if let Some(slot) = self.want_panel(Owner::Thread(thread.clone()), out) {
            let known = Known::of(device, thread, self.said_of_devices());
            self.change_known(slot, |devices| devices.want(known, true));
        }
        self.follow_devices();
        if self.selected() == Some(thread) {
            self.change_tab_here(TabChange::Activate(device.tab()));
        }
    }

    /// Floats `source` over the conversation and closes its tab, keeping what the tab drew,
    /// as upstream's device panel floats its device. A device it takes the card from goes to
    /// the panel, in its tab's place.
    pub(super) fn float(&mut self, source: Source) {
        let Some(thread) = self.thread_key().filter(|_| self.is_drawn(&source)) else {
            return;
        };
        match &source {
            Source::MacApp => self.change_tab_here(TabChange::Close(PanelTab::MacApp)),
            // One that may restart is not there to float.
            Source::Device(device) if self.window.screens().is_waiting(&thread, device) => return,
            Source::Device(device) => {
                let change = match self.card().map(|card| &card.source) {
                    Some(Source::Device(before)) if before != device => TabChange::Replace {
                        old: device.tab(),
                        new: before.tab(),
                    },
                    Some(Source::Device(_) | Source::MacApp) | None => {
                        TabChange::Close(device.tab())
                    }
                };
                self.change_known(self.panel().slot(), |devices| devices.forget(device));
                self.change_tab_here(change);
            }
        }
        self.window.screens_mut().cards.open(thread, source);
        self.follow_devices();
    }

    /// Whether `device` floats as the user closes its tab: a live one that an agent opened,
    /// unless something else floats there.
    pub(super) fn floats_on_close(&self, device: &DeviceKey) -> bool {
        let Some(thread) = self.thread_key() else {
            return false;
        };
        let screens = self.window.screens();
        let cards = &screens.cards;
        let free = !cards.is_taken(&thread) || self.floats(&Source::Device(device.clone()));
        !self.user_opened_device(&thread.id, device)
            && mini_player::floats_on_close(self.window.auto_float(), true)
            && free
            && !screens.is_waiting(&thread, device)
    }

    /// Closes `device` on the thread on screen, until it opens there anew. One the user
    /// opened closes on the server and in its window too, as closing it means. One an agent
    /// opened stays there.
    pub(super) fn close_device(&mut self, device: &DeviceKey, out: &mut Out) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        let was_users = self.window.user_devices_mut().forget(&thread.id, device);
        let server = self.servers.active().filter(|server| {
            let said = server.devices().filter(|_| was_users);
            said.is_some_and(|said| open_on(said, &thread.id).contains(device))
        });
        let on_server = server.is_some();
        if let Some(server) = server {
            // The session's end arrives with the next state.
            let input = DeviceCloseInput {
                host_id: device.host_id.clone(),
                thread_id: thread.id.clone(),
                device_id: device.device_id.clone(),
                shutdown: None,
            };
            let server = server.id();
            out.requests.push(Request::CloseDevice { server, input });
        }
        self.close_device_tab(self.panel().slot(), device);
        let screens = self.window.screens_mut();
        screens.put_away(thread, device.clone(), on_server);
        if was_users {
            self.close_window_of(device);
        }
        self.follow_devices();
    }

    fn close_device_tab(&mut self, slot: Slot, device: &DeviceKey) {
        if let Some(panel) = self.panel_mut(slot) {
            let (tabs, devices) = panel.tabs_and_devices();
            devices.close(device, tabs);
        }
    }

    pub(super) fn close_window_of(&mut self, device: &DeviceKey) {
        let screens = self.window.screens_mut();
        if screens.window_device() == Some(device) {
            screens.close_window();
        }
    }

    /// The user closes the window. Where that is all there is of a device which may restart,
    /// they close the device with it, so it does not float as it comes back.
    pub(super) fn close_waiting_device(&mut self) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        let screens = self.window.screens_mut();
        if let Some(device) = screens.window_device().cloned()
            && screens.is_waiting(&thread, &device)
            && !(screens.cards).floats(&thread, &Source::Device(device.clone()))
        {
            screens.put_away(thread, device, false);
        }
    }

    /// The device is off; closing its tab closes nothing more.
    pub(super) fn device_turned_off(
        &mut self,
        thread: &ServerThread,
        device: &DeviceKey,
        out: &mut Out,
    ) {
        self.window.user_devices_mut().forget(&thread.id, device);
        let cards = &mut self.window.screens_mut().cards;
        cards.unfloat(device, |floated| floated == thread);
        if self.thread_key().as_ref() == Some(thread) {
            self.close_window_of(device);
        }
        // It goes with the next state, unless that came first. One the agent opens after that
        // is a new one, and shows. Its server says, which need not be the one on screen any
        // more.
        let said = self.servers.get(&thread.server).and_then(Server::devices);
        let still_open = said.is_some_and(|said| open_on(said, &thread.id).contains(device));
        let cards = &mut self.window.screens_mut().cards;
        if still_open {
            cards.put_away(thread.clone(), device.clone(), None, true);
        } else {
            cards.bring_back(thread, device);
        }
        if !self.servers.is_active(&thread.server) {
            return;
        }
        if let Some(slot) = self.want_panel(Owner::Thread(thread.id.clone()), out) {
            self.close_device_tab(slot, device);
        }
        self.follow_devices();
    }
}
