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
use tern_protocol::device::{DeviceCloseInput, DeviceServiceState, DeviceSession};

use tern_connections::servers::ServerThread;

use super::*;
use crate::state::{DeviceChange, PanelChange, Slot, TabChange};
use tern_devices_view::device_list::{DeviceList, DeviceListEvent, SetUpDevices};
use tern_devices_view::device_panel::{CloseDevicePanel, PanelDevice, PowerOffDevice, ShowDevices};
use tern_devices_view::device_setup::{DeviceSetup, SetupDone};

#[cfg(test)]
mod tests;

/// A device the thread on screen shows, in the panel, on its card or in a
/// window of its own, and what draws it there.
pub(super) struct ShownDevice {
    pub(super) device: DeviceKey,
    pub(super) panel: Entity<DevicePanel>,
    pub(super) _events: [Subscription; 6],
}

impl Workspace {
    /// Applies what the server at `from` reported of its devices. Only the
    /// active server's shown devices reach their panels.
    pub(super) fn receive_device(
        &mut self,
        from: &ServerKey,
        active: bool,
        event: DeviceEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            DeviceEvent::State(state) => {
                let Some(Run { old, .. }) = self.run_mut(from) else {
                    return;
                };
                tern_devices_view::device_panel::forget_turned_off(&state.devices, cx);
                old.device_state = state;
                old.device_state_loaded = true;
                self.sync_device_setup(from, cx);
                self.device_sessions_changed(from, cx);
                if active {
                    self.follow_devices(cx);
                    self.update_host_diagnostics(cx);
                }
            }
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

    /// The active server's devices, once it sent them.
    fn loaded_device_state(&self) -> Option<&DeviceServiceState> {
        self.active_run()
            .map(|run| &run.old)
            .filter(|old| old.device_state_loaded)
            .map(|old| &old.device_state)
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
        self.loaded_device_state().is_some_and(devices::needs_setup)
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
        let floating = || {
            let card = self.floating.players.get(&self.thread_key()?)?;
            match &card.source {
                Source::Device(device) => Some(device.clone()),
                Source::MacApp => None,
            }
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
        let players = &mut self.floating.players;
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
                    this.user_devices.open(thread, device);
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
            let players = &mut self.floating.players;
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
        let state = self.loaded_device_state().cloned();
        let thread = self.state.selected().cloned();
        if let Some(list) = self.device_list() {
            list.update(cx, |list, cx| list.set(backend, state.as_ref(), thread, cx));
        }
    }

    /// Tells the setup what the server at `from` says of its devices, if it is that one's.
    /// The window may have gone to another server under it.
    fn sync_device_setup(&self, from: &ServerKey, cx: &mut Context<Self>) {
        let (Some((of, setup)), Some(server)) = (&self.device_setup, self.servers().get(from))
        else {
            return;
        };
        if let (Some(setup), Some(run)) = (setup.upgrade(), self.runs.of(server))
            && *of == server.id()
        {
            let state = run.old.device_state.clone();
            setup.update(cx, |setup, cx| setup.set_state(state, cx));
        }
    }

    /// Opens the setup of the active server's devices.
    pub(super) fn open_device_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(server), Some(backend), Some(state)) = (
            self.servers().active().map(state::Server::id),
            self.backend().cloned(),
            self.loaded_device_state().cloned(),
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
        self.device_setup = Some((server, setup.downgrade()));
        tern_devices_view::device_setup::open_dialog(setup, window, cx);
    }

    /// Whether the user opened `device` on the thread on screen.
    pub(super) fn user_opened(&self, device: &DeviceKey) -> bool {
        self.state
            .selected()
            .is_some_and(|thread| self.user_devices.opened(thread, device))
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
        let players = &self.floating.players;
        let open: Vec<DeviceKey> = devices::open_on(self.device_state(), &thread.id)
            .map(DeviceKey::of_session)
            .collect();
        let in_tabs = panel.into_iter();
        let in_tabs = in_tabs.flat_map(|panel| device_tabs::in_tabs(panel.tabs()));
        let waiting: Vec<_> = in_tabs
            .filter(|device| !open.contains(device) && self.floating.is_waiting(thread, device))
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
            self.thread_key().as_ref() == Some(thread) && self.floating.window_is_taken();
        let mut from_list: Vec<_> = device_tabs::in_tabs(panel.tabs()).collect();
        from_list.retain(|device| self.user_devices.opened(&thread.id, device));
        let follow = DeviceChange::Follow {
            open: devices,
            from_list,
            may_show_panel: !in_window && !self.floating.players.is_taken(thread),
        };
        self.change_devices(slot, follow, cx);
        self.match_device_list(slot, cx);
    }

    /// What draws `device`, if the thread on screen shows it.
    pub(super) fn device_panel(&self, device: &DeviceKey) -> Option<&Entity<DevicePanel>> {
        self.device
            .iter()
            .find(|shown| &shown.device == device)
            .map(|shown| &shown.panel)
    }

    /// What draws the simulator with this UDID, if the thread on screen shows
    /// it.
    fn simulator_panel(&self, udid: &str) -> Option<Entity<DevicePanel>> {
        self.device
            .iter()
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
        for shown in &self.device {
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
    /// opens, closes or turns them.
    pub(super) fn follow_devices(&mut self, cx: &mut Context<Self>) {
        let thread = self.thread_key();
        let mut shown = Vec::new();
        if let Some(thread) = &thread {
            self.follow_device_tabs(self.panel().slot(), thread, cx);
            shown.extend(device_tabs::in_tabs(self.panel().tabs()));
            let card = match self.floating.players.get(thread).map(|card| &card.source) {
                Some(Source::Device(device)) => Some(device),
                Some(Source::MacApp) | None => None,
            };
            // The window belongs to the thread that was on screen as it opened,
            // so on another one it counts only for a device that one has too.
            let window = self.floating.window_device().filter(|device| {
                self.floating.is_waiting(thread, device)
                    || devices::open_on(self.device_state(), &thread.id)
                        .any(|session| DeviceKey::of_session(session) == **device)
            });
            for device in card.into_iter().chain(window) {
                if !shown.contains(device) {
                    shown.push(device.clone());
                }
            }
        }
        self.device.retain(|open| shown.contains(&open.device));
        for device in shown {
            let waiting = thread
                .as_ref()
                .is_some_and(|thread| self.floating.is_waiting(thread, &device));
            if let Some(panel) = self.device_panel(&device).cloned() {
                panel.update(cx, |panel, cx| {
                    panel.set_waiting(waiting, cx);
                    // The backend can reconnect while the device stays open.
                    panel.follow(cx);
                });
            } else if let Some(session) = thread.as_ref().and_then(|thread| {
                devices::open_on(self.device_state(), &thread.id)
                    .find(|session| DeviceKey::of_session(session) == device)
                    .cloned()
            }) {
                let shown = self.shown_device(session, cx);
                self.device.push(shown);
            }
        }
        self.sync_devices(cx);
        self.sync_player(cx);
        cx.notify();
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
        self.user_devices.forget(&thread.id, device);
        self.forget_device(thread, device, cx);
        // It goes with the next state, unless that came first. One the agent
        // opens after that is a new one, and shows. Its server says, which need
        // not be the one on screen any more.
        let said = self.run(&thread.server).map(|run| &run.old.device_state);
        let still_open = said.is_some_and(|said| {
            devices::open_on(said, &thread.id)
                .any(|session| DeviceKey::of_session(session) == *device)
        });
        let players = &mut self.floating.players;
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
        let users = letting_go && self.user_devices.forget(&thread.id, device);
        let closing = users
            && devices::open_on(self.device_state(), &thread.id)
                .any(|session| DeviceKey::of_session(session) == *device);
        if closing && let Some(backend) = self.backend() {
            let input = DeviceCloseInput {
                host_id: device.host_id.clone(),
                thread_id: thread.id.clone(),
                device_id: device.device_id.clone(),
                shutdown: None,
            };
            // The session's end arrives with the next state.
            drop(device_server::call(backend, DeviceCall::Close(input)));
        }
        let closed = DeviceChange::Close(device.clone());
        self.change_devices(self.panel().slot(), closed, cx);
        self.floating.put_away(thread, device.clone(), closing);
        if users {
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
            .players
            .unfloat(device, |thread| thread.server == server);
        self.close_window_of(device, cx);
        self.follow_devices(cx);
    }

    /// Has nothing wait for `device` on `thread`, which the user turned off.
    fn forget_device(&mut self, thread: &ServerThread, device: &DeviceKey, cx: &mut Context<Self>) {
        self.floating
            .players
            .unfloat(device, |floated| floated == thread);
        if self.thread_key().as_ref() == Some(thread) {
            self.close_window_of(device, cx);
        }
    }

    fn close_window_of(&mut self, device: &DeviceKey, cx: &mut Context<Self>) {
        if self.floating.window_device() == Some(device) {
            self.close_window(cx);
        }
    }
}

impl Workspace {
    /// Tells the device panels what the server now says of their hosts.
    fn update_host_diagnostics(&mut self, cx: &mut Context<Self>) {
        for shown in &self.device {
            let diagnostics = devices::host_diagnostics(self.device_state(), &shown.device.host_id);
            shown
                .panel
                .update(cx, |panel, cx| panel.set_host_diagnostics(diagnostics, cx));
        }
    }
}
