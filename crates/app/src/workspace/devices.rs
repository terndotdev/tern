//! The devices' tabs and the setup: listing the server's devices, opening
//! them for the thread on screen, each in a tab of its own, and closing what
//! the user opened.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use std::rc::Rc;

use gpui_kit::component::notification::{Notification, NotificationDelivery};
use tern_core::panel::owners::Owner;
use tern_devices::device_tabs::{self, Known, LIST};
use tern_devices::mini_player::Source;
use tern_devices::server::{self as device_server, DeviceCall, DeviceEvent};
use tern_devices::{self as devices, DeviceKey};
use tern_protocol::device::{DeviceCloseInput, DeviceSession};

use tern_connections::servers::ServerThread;

use super::stage::ShownDevice;
use super::*;
use crate::state::{
    ClosedDevice, DeviceChange, DevicesChange, PanelChange, Reply, Slot, TabChange,
};
use tern_devices_view::device_list::{DeviceList, DeviceListEvent, SetUpDevices};
use tern_devices_view::device_panel::{CloseDevicePanel, PanelDevice, PowerOffDevice, ShowDevices};
use tern_devices_view::device_setup::{DeviceSetup, SetupDone};

#[cfg(test)]
mod tests;

impl Workspace {
    /// What follows once the state has what the server at `from` says of its devices.
    pub(super) fn devices_came(&mut self, from: &ServerKey, active: bool, cx: &mut Context<Self>) {
        let Some(said) = self.servers().get(from).and_then(state::Server::devices) else {
            return;
        };
        tern_devices_view::device_panel::forget_turned_off(&said.devices, cx);
        self.sync_device_setup(from, cx);
        self.device_sessions_changed(from, cx);
        if active {
            self.follow_devices(cx);
            self.update_host_diagnostics(cx);
        }
    }

    /// Shows what a server streams of a device. Only the devices of the one on screen are
    /// drawn.
    pub(super) fn receive_device(
        &mut self,
        active: bool,
        event: DeviceEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            // `route` gave this to the state.
            DeviceEvent::State(_) => {}
            _ if !active => {}
            DeviceEvent::Screen(device, screen) => {
                if let Some(panel) = self.simulator_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_screen(screen, cx));
                }
            }
            DeviceEvent::Status(device, status) => {
                if let Some(panel) = self.simulator_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_status(status, cx));
                }
            }
            DeviceEvent::PasteFailed(_) => self.say_paste_failed(cx),
            #[cfg(target_os = "macos")]
            DeviceEvent::Frame(device, frame) => {
                // Only the panel draws again, not the rest of the window.
                if let Some(panel) = self.simulator_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_frame(frame, cx));
                }
            }
        }
    }

    /// Says in a toast over this window that a simulator did not take what was
    /// pasted, wherever its screen shows.
    fn say_paste_failed(&self, cx: &mut Context<Self>) {
        struct PasteFailed;

        let note = Notification::error(tern_devices_view::text::t(cx).rail.paste_failed)
            .id::<PasteFailed>()
            .delivery(NotificationDelivery::InApp);
        let window = self.door.window();
        // The event came in while the window is under update.
        cx.defer(move |cx| {
            // The window may have closed meanwhile.
            #[expect(
                clippy::disallowed_methods,
                reason = "deferred until the window's own update is over"
            )]
            let _ = window.update(cx, |_, window, cx| window.push_notification(note, cx));
        });
    }

    /// Shows the thread's device, or closes its tab, or the list's, when that
    /// shows. A server whose devices are not set up opens the setup first.
    pub(super) fn toggle_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.panel().tabs().active().cloned();
        match shown.filter(|tab| *tab == LIST || DeviceKey::of_tab(tab).is_some()) {
            Some(tab) => self.close_panel_tab(&tab, cx),
            None if self.needs_device_setup() => self.open_device_setup(window, cx),
            None => self.show_devices(cx),
        }
    }

    fn needs_device_setup(&self) -> bool {
        self.state.devices().is_some_and(devices::needs_setup)
    }

    /// Shows the tab of the list to pick a device from, beside those of the
    /// devices that are open. A server whose devices are not set up opens the
    /// setup first.
    pub(super) fn add_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.needs_device_setup() {
            self.open_device_setup(window, cx);
        } else {
            self.show_device_list(cx);
        }
    }

    /// Goes to the device of the thread on screen: the one whose tab showed
    /// last, else the one that floats over the conversation, which comes into
    /// the panel. Without one it shows the list.
    pub(super) fn show_devices(&mut self, cx: &mut Context<Self>) {
        let floating = || match &self.card()?.source {
            Source::Device(device) => Some(device.clone()),
            Source::MacApp => None,
        };
        match self.last_device().or_else(floating) {
            Some(device) => self.show_device(&device, cx),
            None => self.show_device_list(cx),
        }
    }

    /// Brings `device` forward in the panel on screen, at the user's wish,
    /// also off the card. Shows the list instead of one that is not open,
    /// until it is back if it restarts on the card.
    pub(super) fn show_device(&mut self, device: &DeviceKey, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        let players = &mut self.floating.screens.cards;
        let source = Source::Device(device.clone());
        let card = players.get(&thread).filter(|card| card.source == source);
        let restarting = card.filter(|card| card.is_waiting()).cloned();
        players.unfloat(device, |floated| *floated == thread);
        let (known, for_list) = match &restarting {
            Some(card) => (Known::restarting(device, card), true),
            None => (Known::of(device, &thread.id, self.device_state()), false),
        };
        let slot = self.panel().slot();
        let want = DeviceChange::Want {
            device: known,
            for_list,
        };
        self.change_devices(slot, want, cx);
        self.follow_devices(cx);
        if self.has_tab(slot, &device.tab()) {
            self.change_tabs(slot, TabChange::Activate(device.tab()), cx);
        } else {
            if restarting.is_none() {
                self.change_devices(slot, DeviceChange::Forget(device.clone()), cx);
            }
            self.show_device_list(cx);
        }
    }

    /// Shows the tab of the list in the panel on screen, and has the server
    /// list its devices again.
    pub(super) fn show_device_list(&mut self, cx: &mut Context<Self>) {
        let slot = self.panel().slot();
        self.open_tab(slot, LIST, cx);
        self.match_device_list(slot, cx);
        self.sync_devices(cx);
        if let Some(list) = self.device_list() {
            list.update(cx, |list, cx| list.probe(cx));
        }
        cx.notify();
    }

    /// Brings the devices forward in the panel at `slot`, `thread`'s, for its
    /// agent: the device of [`Self::agents_device`], else the list.
    pub(super) fn show_agents_device(
        &mut self,
        slot: Slot,
        thread: &ServerThread,
        cx: &mut Context<Self>,
    ) {
        self.follow_device_tabs(slot, thread, cx);
        if let Some(device) = self.agents_device(thread, self.state.panel_at(slot)) {
            self.open_tab(slot, device.tab(), cx);
        } else if self.thread_key().as_ref() == Some(thread) {
            self.show_device_list(cx);
        } else {
            // It is told its devices as the thread comes back.
            self.open_tab(slot, LIST, cx);
            self.match_device_list(slot, cx);
        }
    }

    /// The device an agent of `thread` gets to see in its `panel`, if that has one yet:
    /// the one whose tab showed last, else the last the panel gets a tab for.
    pub(super) fn agents_device(
        &self,
        thread: &ServerThread,
        panel: Option<&state::Panel>,
    ) -> Option<DeviceKey> {
        let mut devices = self.tab_devices_of(thread, panel);
        let last = panel.and_then(|panel| panel.device_tabs().last(panel.tabs()));
        last.filter(|last| devices.contains(last))
            .or_else(|| devices.pop())
    }

    /// The list in the panel on screen, while its tab is open.
    fn device_list(&self) -> Option<&Entity<DeviceList>> {
        let (list, _) = self.views()?.devices.as_ref()?;
        Some(list)
    }

    /// Has the panel at `slot` hold the list while its tab is open, and no longer.
    fn match_device_list(&mut self, slot: Slot, cx: &mut Context<Self>) {
        if self.has_tab(slot, &LIST) {
            self.make_device_list(slot, cx);
        } else {
            self.stage.panels.views_mut(slot).devices = None;
        }
    }

    fn make_device_list(&mut self, slot: Slot, cx: &mut Context<Self>) {
        let devices = &mut self.stage.panels.views_mut(slot).devices;
        if devices.is_none() {
            let this = cx.weak_entity();
            let set_up: SetUpDevices = Rc::new(move |window, cx| {
                // Once the workspace is gone there is nothing to set up.
                let _ = this.update(cx, |this, cx| this.open_device_setup(window, cx));
            });
            let list = cx.new(|_| DeviceList::new(set_up));
            let events = cx.subscribe(&list, |this, _, event, cx| match event {
                DeviceListEvent::Opened(thread, device) => {
                    let opened = DevicesChange::Opened {
                        thread: thread.clone(),
                        device: device.clone(),
                    };
                    this.take(Input::Devices(opened), cx);
                    this.user_picked(thread, device, cx);
                }
                DeviceListEvent::Shown(thread, device) => this.user_picked(thread, device, cx),
                DeviceListEvent::Stopped(device) => this.forget_stopped(device, cx),
            });
            *devices = Some((list, events));
        }
    }

    /// The user picked `device` in the list of `thread`, whose place its tab
    /// takes.
    fn user_picked(&mut self, thread: &ThreadId, device: &DeviceKey, cx: &mut Context<Self>) {
        if let Some(server) = self.servers().active_key().cloned() {
            let players = &mut self.floating.screens.cards;
            let thread = ServerThread::new(server, thread.clone());
            players.bring_back(&thread, device);
            // It may float, also since the state with its session came first.
            players.unfloat(device, |floated| *floated == thread);
        }
        // It may open after the user left the thread.
        self.on_panel_of(Owner::Thread(thread.clone()), cx, |this, slot, cx| {
            let want = DeviceChange::Want {
                device: Known::of(device, thread, this.device_state()),
                for_list: true,
            };
            this.change_devices(slot, want, cx);
        });
        self.follow_devices(cx);
        if self.state.selected() == Some(thread) {
            let front = TabChange::Activate(device.tab());
            self.change_tabs(self.panel().slot(), front, cx);
        }
    }

    /// Tells the list what the server on screen has now.
    pub(super) fn sync_devices(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend().cloned();
        let state = self.state.devices().cloned();
        let thread = self.state.selected().cloned();
        if let Some(list) = self.device_list() {
            list.update(cx, |list, cx| list.set(backend, state.as_ref(), thread, cx));
        }
    }

    /// Tells the setup what the server at `from` says of its devices, if it is that one's.
    /// The window may have gone to another server under it.
    fn sync_device_setup(&self, from: &ServerKey, cx: &mut Context<Self>) {
        let (Some((of, setup)), Some(server)) =
            (&self.stage.devices.setup, self.servers().get(from))
        else {
            return;
        };
        if let (Some(setup), Some(said)) = (setup.upgrade(), server.devices())
            && *of == server.id()
        {
            let said = said.clone();
            setup.update(cx, |setup, cx| setup.set_state(said, cx));
        }
    }

    /// Opens the setup of the active server's devices.
    pub(super) fn open_device_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(server), Some(backend), Some(state)) = (
            self.servers().active().map(state::Server::id),
            self.backend().cloned(),
            self.state.devices().cloned(),
        ) else {
            return;
        };
        let setup = cx.new(|_| DeviceSetup::new(backend, state));
        setup.update(cx, |setup, cx| setup.probe(cx));
        cx.subscribe_in(&setup, window, move |this, _, _: &SetupDone, window, cx| {
            window.close_dialog(cx);
            if this.servers().active().map(state::Server::id) == Some(server) {
                this.show_devices(cx);
            }
        })
        .detach();
        self.stage.devices.setup = Some((server, setup.downgrade()));
        tern_devices_view::device_setup::open_dialog(setup, window, cx);
    }

    /// Whether the user opened `device` on the thread on screen.
    pub(super) fn user_opened(&self, device: &DeviceKey) -> bool {
        self.state
            .selected()
            .is_some_and(|thread| self.state.user_opened_device(thread, device))
    }

    /// The device of the panel on screen whose tab showed last, whether or not
    /// the panel shows.
    pub(super) fn last_device(&self) -> Option<DeviceKey> {
        let panel = self.panel();
        panel.device_tabs().last(panel.tabs())
    }

    /// The devices `panel`, of the active server's `thread`, has tabs for:
    /// those that are open and neither closed by the user nor on the thread's
    /// card. One on the card keeps the tab it had as the panel was put away,
    /// and one in the window its tab while it may restart.
    fn tab_devices_of(
        &self,
        thread: &ServerThread,
        panel: Option<&state::Panel>,
    ) -> Vec<DeviceKey> {
        let players = &self.floating.screens.cards;
        let open: Vec<DeviceKey> = devices::open_on(self.device_state(), &thread.id)
            .map(DeviceKey::of_session)
            .collect();
        let in_tabs = panel.into_iter();
        let in_tabs = in_tabs.flat_map(|panel| device_tabs::in_tabs(panel.tabs()));
        let waiting: Vec<_> = in_tabs
            .filter(|device| {
                !open.contains(device) && self.floating.screens.is_waiting(thread, device)
            })
            .collect();
        let keeps = |device: &DeviceKey| {
            panel.is_some_and(|panel| {
                panel.device_tabs().kept() == Some(device) && panel.tabs().contains(&device.tab())
            })
        };
        open.into_iter()
            .chain(waiting)
            .filter(|device| !players.is_put_away(thread, device))
            .filter(|device| {
                !players.floats(thread, &Source::Device(device.clone())) || keeps(device)
            })
            .collect()
    }

    /// Gives the devices of the active server's `thread` their tabs in the
    /// panel at `slot`, which is that thread's. While something of the
    /// thread is on its card or in the window, a panel that is put away stays
    /// so, with the tabs in it.
    fn follow_device_tabs(&mut self, slot: Slot, thread: &ServerThread, cx: &mut Context<Self>) {
        let Some(panel) = self.state.panel_at(slot) else {
            return;
        };
        let devices = self.tab_devices_of(thread, Some(panel));
        // The window has what the thread on screen shows.
        let in_window =
            self.thread_key().as_ref() == Some(thread) && self.floating.screens.window_is_taken();
        let follow = DeviceChange::Follow {
            open: devices,
            may_show_panel: !in_window && !self.floating.screens.cards.is_taken(thread),
        };
        self.change_devices(slot, follow, cx);
        self.match_device_list(slot, cx);
    }

    /// What draws `device`, if the thread on screen shows it.
    pub(super) fn device_panel(&self, device: &DeviceKey) -> Option<&Entity<DevicePanel>> {
        self.stage.devices.panel(device)
    }

    /// What draws the simulator with this UDID, if the thread on screen shows
    /// it.
    fn simulator_panel(&self, udid: &str) -> Option<Entity<DevicePanel>> {
        let mut shown = self.stage.devices.shown.iter();
        shown
            .find(|shown| shown.device.device_id == udid)
            .map(|shown| shown.panel.clone())
    }

    /// Has only the devices take video whose screen is drawn: in the panel,
    /// while it is drawn with their tab in front, on the card, or in the
    /// window. `panel` and `conversation` say which of those two are drawn.
    pub(super) fn rest_devices(&mut self, panel: bool, conversation: bool, cx: &mut Context<Self>) {
        if self.state.drawn_device_lags() {
            let drawn = TabChange::Device(DeviceChange::Drawn);
            let drawn = PanelChange::In(self.panel().slot(), drawn);
            self.take_quietly(Input::Panel(drawn), cx);
        }
        let in_panel = self.panel_source().filter(|_| panel);
        for shown in &self.stage.devices.shown {
            let source = Source::Device(shown.device.clone());
            let on_card = conversation
                && self.floats_now(&source)
                && self.panel_source().as_ref() != Some(&source);
            let drawn = on_card || in_panel.as_ref() == Some(&source) || self.in_window(&source);
            shown
                .panel
                .update(cx, |panel, cx| panel.set_drawn(drawn, cx));
        }
    }

    /// Shows the devices of the thread on screen where each is: in the panel,
    /// on the card or in the window. It follows them as the agent or the user
    /// opens, closes or turns them. Only this has another one drawn or one no
    /// longer ([`DevicesChange::Show`]).
    pub(super) fn follow_devices(&mut self, cx: &mut Context<Self>) {
        let thread = self.thread_key();
        let mut apart = Vec::new();
        if let Some(thread) = &thread {
            self.follow_device_tabs(self.panel().slot(), thread, cx);
            let card = match self.card().map(|card| &card.source) {
                Some(Source::Device(device)) => Some(device),
                Some(Source::MacApp) | None => None,
            };
            // The window belongs to the thread that was on screen as it opened,
            // so on another one it counts only for a device that one has too.
            let window = self.floating.screens.window_device().filter(|device| {
                self.floating.screens.is_waiting(thread, device)
                    || devices::open_on(self.device_state(), &thread.id)
                        .any(|session| DeviceKey::of_session(session) == **device)
            });
            apart.extend(card.into_iter().chain(window).cloned());
        }
        self.take(Input::Devices(DevicesChange::Show { apart }), cx);
        for shown in &self.stage.devices.shown {
            let waiting = thread
                .as_ref()
                .is_some_and(|thread| self.floating.screens.is_waiting(thread, &shown.device));
            shown.panel.update(cx, |panel, cx| {
                panel.set_waiting(waiting, cx);
                // The backend can reconnect while the device stays open.
                panel.follow(cx);
            });
        }
        self.sync_devices(cx);
        let devices = self.stage.devices.shown.iter();
        let mut drawn: Vec<Source> = devices
            .map(|shown| Source::Device(shown.device.clone()))
            .collect();
        drawn.extend(self.screen_of(&Source::MacApp).map(|_| Source::MacApp));
        let screens = &mut self.floating.screens;
        screens.settle_window(|source| drawn.contains(source));
        self.follow_screens(cx);
    }

    /// Keeps what draws each of `open`, the devices of the thread on screen, and nothing
    /// for others.
    pub(super) fn keep_devices(&mut self, open: Vec<DeviceKey>, cx: &mut Context<Self>) {
        for device in self.stage.devices.keep(open) {
            let thread = self.state.selected();
            let session = thread.and_then(|thread| {
                devices::open_on(self.device_state(), thread)
                    .find(|session| DeviceKey::of_session(session) == device)
            });
            if let Some(session) = session.cloned() {
                let shown = self.shown_device(session, cx);
                self.stage.devices.shown.push(shown);
            }
        }
    }

    /// What draws the device of `session` and tells the workspace what the
    /// user asks of it there.
    fn shown_device(&mut self, session: DeviceSession, cx: &mut Context<Self>) -> ShownDevice {
        let device = DeviceKey::of_session(&session);
        let state = self.device_state();
        let shown = PanelDevice {
            name: state
                .devices
                .iter()
                .find(|listed| DeviceKey::of(listed) == device)
                .map(|listed| listed.name.clone())
                .unwrap_or_else(|| tern_devices_view::text::t(cx).device.into()),
            id: session.device_id,
            platform: session.platform,
            host_kind: state.host(&session.host_id).map(|host| host.kind),
            host_diagnostics: devices::host_diagnostics(state, &session.host_id),
            host_id: session.host_id,
        };
        let backend = self.backend().cloned();
        let panel = cx.new(|cx| DevicePanel::new(shown, backend, cx));
        let simulator = device.device_id.clone();
        let input = cx.subscribe(&panel, move |this, _, DeviceInput(message), _| {
            if let Some(backend) = this.backend() {
                device_server::send_input(backend, simulator.clone(), message.clone());
            }
        });
        let source = Source::Device(device.clone());
        let float = cx.subscribe(&panel, {
            let source = source.clone();
            move |this, _, _: &tern_devices_view::place::Float, cx| this.float(source.clone(), cx)
        });
        let open = cx.subscribe(
            &panel,
            move |this, _, _: &tern_devices_view::place::OpenWindow, cx| {
                this.toggle_window(source.clone(), cx)
            },
        );
        let list = cx.subscribe(&panel, |this, _, _: &ShowDevices, cx| {
            this.show_device_list(cx);
        });
        let tab = device.tab();
        let close = cx.subscribe(&panel, move |this, _, _: &CloseDevicePanel, cx| {
            this.close_panel_tab(&tab, cx);
        });
        let power_off = cx.subscribe(&panel, |this, panel, _: &PowerOffDevice, cx| {
            this.power_off_device(panel, cx);
        });
        ShownDevice {
            device,
            panel,
            _events: [input, float, open, list, close, power_off],
        }
    }

    /// Closes the device `panel` shows and turns it off, then closes its
    /// tab, as upstream's "Power off device". A failure shows in the panel.
    fn power_off_device(&mut self, panel: Entity<DevicePanel>, cx: &mut Context<Self>) {
        let device = panel.read(cx).device();
        let (Some(backend), Some(thread)) = (self.backend(), self.thread_key()) else {
            return;
        };
        let input = DeviceCloseInput {
            host_id: device.host_id.clone(),
            thread_id: thread.id.clone(),
            device_id: device.device_id.clone(),
            shutdown: Some(true),
        };
        let closing = device_server::call(backend, DeviceCall::Close(input));
        cx.spawn(async move |this, cx| {
            let result = closing.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.powered_off(&thread, &device, cx),
                Err(error) => panel.update(cx, |panel, cx| panel.set_error(&error, cx)),
            });
        })
        .detach();
    }

    /// Lets go of `device` on `thread`, which the user turned off there, and
    /// closes its tab.
    fn powered_off(&mut self, thread: &ServerThread, device: &DeviceKey, cx: &mut Context<Self>) {
        // The device is off; closing the tab closes nothing more.
        let off = DevicesChange::TurnedOff {
            thread: thread.id.clone(),
            device: device.clone(),
        };
        self.take(Input::Devices(off), cx);
        self.forget_device(thread, device, cx);
        // It goes with the next state, unless that came first. One the agent
        // opens after that is a new one, and shows. Its server says, which need
        // not be the one on screen any more.
        let server = self.servers().get(&thread.server);
        let said = server.and_then(state::Server::devices);
        let still_open = said.is_some_and(|said| {
            devices::open_on(said, &thread.id)
                .any(|session| DeviceKey::of_session(session) == *device)
        });
        let players = &mut self.floating.screens.cards;
        if still_open {
            players.put_away(thread.clone(), device.clone(), None, true);
        } else {
            players.bring_back(thread, device);
        }
        if !self.servers().is_active(&thread.server) {
            return;
        }
        self.on_panel_of(Owner::Thread(thread.id.clone()), cx, |this, slot, cx| {
            this.change_devices(slot, DeviceChange::Close(device.clone()), cx);
            this.match_device_list(slot, cx);
        });
        self.follow_devices(cx);
    }

    /// Closes `device` on the thread on screen, until it opens there anew.
    /// One the user opened closes on the server and in its window too when
    /// `letting_go`, as closing it means. One the agent opened stays there.
    pub(super) fn put_away_device(
        &mut self,
        device: &DeviceKey,
        letting_go: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        let closes = DevicesChange::Closes {
            device: device.clone(),
            letting_go,
        };
        let closed = self.take_for_reply(Input::Devices(closes), cx);
        let Some(Reply::DeviceClosed(ClosedDevice {
            was_users,
            on_server,
        })) = closed
        else {
            return;
        };
        self.floating
            .screens
            .put_away(thread, device.clone(), on_server);
        if was_users {
            self.close_window_of(device, cx);
        }
    }

    /// Has nothing wait for `device`, which the user turned off for every
    /// thread of the active server.
    fn forget_stopped(&mut self, device: &DeviceKey, cx: &mut Context<Self>) {
        let Some(server) = self.servers().active_key().cloned() else {
            return;
        };
        self.floating
            .screens
            .cards
            .unfloat(device, |thread| thread.server == server);
        self.close_window_of(device, cx);
        self.follow_devices(cx);
    }

    /// Has nothing wait for `device` on `thread`, which the user turned off.
    fn forget_device(&mut self, thread: &ServerThread, device: &DeviceKey, cx: &mut Context<Self>) {
        self.floating
            .screens
            .cards
            .unfloat(device, |floated| floated == thread);
        if self.thread_key().as_ref() == Some(thread) {
            self.close_window_of(device, cx);
        }
    }

    fn close_window_of(&mut self, device: &DeviceKey, cx: &mut Context<Self>) {
        if self.floating.screens.window_device() == Some(device) {
            self.floating.screens.close_window();
            self.follow_screens(cx);
        }
    }
}

impl Workspace {
    /// Tells the device panels what the server now says of their hosts.
    fn update_host_diagnostics(&mut self, cx: &mut Context<Self>) {
        for shown in &self.stage.devices.shown {
            let diagnostics = devices::host_diagnostics(self.device_state(), &shown.device.host_id);
            shown
                .panel
                .update(cx, |panel, cx| panel.set_host_diagnostics(diagnostics, cx));
        }
    }
}
