//! The device tab and its setup: listing the server's devices, opening one
//! for the thread on screen, and closing what the user opened.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use std::rc::Rc;

use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::mini_player::Source;
use tern_devices::server::{self as device_server, DeviceCall, DeviceEvent};
use tern_devices::{self as devices, DeviceKey};
use tern_protocol::device::{DeviceCloseInput, DeviceServiceState, DeviceSession};

use tern_connections::servers::ServerThread;

use super::*;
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
                let Some(server) = self.servers.get_mut(from) else {
                    return;
                };
                server.device_state = state;
                server.device_state_loaded = true;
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
            #[cfg(target_os = "macos")]
            DeviceEvent::Frame(device, frame) => {
                // Only the panel draws again, not the rest of the window.
                if let Some(panel) = self.simulator_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_frame(frame, cx));
                }
            }
        }
    }

    /// The active server's devices, once it sent them.
    fn loaded_device_state(&self) -> Option<&DeviceServiceState> {
        self.servers
            .active()
            .filter(|server| server.device_state_loaded)
            .map(|server| &server.device_state)
    }

    /// Shows the device tab, or hides it when it shows. A server whose
    /// devices are not set up opens the setup first.
    pub(super) fn toggle_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::Device);
        if self.panel.tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
            return;
        }
        self.open_devices(window, cx);
    }

    /// Shows the device tab. A server whose devices are not set up opens
    /// the setup first.
    pub(super) fn open_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loaded_device_state().is_some_and(devices::needs_setup) {
            self.open_device_setup(window, cx);
            return;
        }
        self.show_devices(cx);
    }

    /// Opens the device tab on the list, or on the device the thread shows.
    pub(super) fn show_devices(&mut self, cx: &mut Context<Self>) {
        // A device floating over the conversation comes into the tab, unless
        // the tab has another.
        if self.tab_device().is_none() {
            self.device_to_panel(cx);
        }
        self.open_device_tab(cx);
        cx.notify();
    }

    /// Takes the device off the card of the thread on screen, for the panel to
    /// show it.
    pub(super) fn device_to_panel(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        let players = &mut self.floating.players;
        if let Some(Source::Device(device)) = players.get(&thread).map(|card| card.source.clone()) {
            players.close(&thread);
            self.panel.device_wanted = Some(device);
            self.follow_devices(cx);
        }
    }

    /// Brings the device tab forward in the panel on screen, and has the
    /// server list its devices again.
    pub(super) fn open_device_tab(&mut self, cx: &mut Context<Self>) {
        self.place_devices(cx);
        self.sync_devices(cx);
        if let Some((list, _)) = &self.panel.devices {
            list.update(cx, |list, cx| list.probe(cx));
        }
    }

    /// Puts the device tab in front in the panel, also of a thread that is
    /// not on screen: it is told its devices as the thread comes back.
    pub(super) fn place_devices(&mut self, cx: &mut Context<Self>) {
        self.make_device_list(cx);
        self.panel
            .tabs
            .open(PanelTab::Tool(ToolTab::Device), &prefs::get(cx).panel_tools);
    }

    fn make_device_list(&mut self, cx: &mut Context<Self>) {
        if self.panel.devices.is_none() {
            let this = cx.weak_entity();
            let set_up: SetUpDevices = Rc::new(move |window, cx| {
                // Once the workspace is gone there is nothing to set up.
                let _ = this.update(cx, |this, cx| this.open_device_setup(window, cx));
            });
            let list = cx.new(|_| DeviceList::new(set_up));
            let events = cx.subscribe(&list, |this, _, event, cx| match event {
                DeviceListEvent::Opened(thread, device) => this.user_picked(thread, device, cx),
                DeviceListEvent::Stopped(device) => this.forget_stopped(device, cx),
            });
            self.panel.devices = Some((list, events));
        }
    }

    /// The user opened `device` on `thread` from the list, which shows it in
    /// the panel.
    fn user_picked(&mut self, thread: &ThreadId, device: &DeviceKey, cx: &mut Context<Self>) {
        self.user_devices.open(thread, device);
        if let Some(server) = self.servers.active_key().cloned() {
            let players = &mut self.floating.players;
            let thread = ServerThread::new(server, thread.clone());
            players.bring_back(&thread, device);
            // The state with its session can come first, and float it.
            players.unfloat(device, |floated| *floated == thread);
        }
        // It may open after the user left the thread.
        self.on_panel_of(Owner::Thread(thread.clone()), cx, |this, _| {
            this.panel.device_wanted = Some(device.clone());
        });
        self.follow_devices(cx);
    }

    /// Tells the list and the setup what the server has now.
    pub(super) fn sync_devices(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend().cloned();
        let state = self.loaded_device_state().cloned();
        let thread = self.selected.clone();
        if let Some((list, _)) = &self.panel.devices {
            list.update(cx, |list, cx| list.set(backend, state.as_ref(), thread, cx));
        }
        if let (Some(setup), Some(state)) = (self.device_setup.upgrade(), state) {
            setup.update(cx, |setup, cx| setup.set_state(state, cx));
        }
    }

    /// Opens the setup of the active server's devices.
    pub(super) fn open_device_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(backend), Some(state)) =
            (self.backend().cloned(), self.loaded_device_state().cloned())
        else {
            return;
        };
        let setup = cx.new(|_| DeviceSetup::new(backend, state));
        setup.update(cx, |setup, cx| setup.probe(cx));
        cx.subscribe_in(&setup, window, |this, _, _: &SetupDone, window, cx| {
            window.close_dialog(cx);
            this.show_devices(cx);
        })
        .detach();
        self.device_setup = setup.downgrade();
        tern_devices_view::device_setup::open_dialog(setup, window, cx);
    }

    /// Whether the user opened `device` on the thread on screen.
    pub(super) fn user_opened(&self, device: &DeviceKey) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|thread| self.user_devices.opened(thread, device))
    }

    /// The device the panel on screen has its tab for, whether or not the
    /// panel shows. `None` leaves the tab to the list.
    pub(super) fn tab_device(&self) -> Option<DeviceKey> {
        self.tab_device_of(&self.thread_key()?, &self.panel)
    }

    /// The device `panel`, of the active server's `thread`, has its tab for:
    /// one that is neither on the thread's card nor closed by the user. Without
    /// one it is the device on the card that the tab was kept for as the panel
    /// was put away, or one it showed that may restart.
    pub(super) fn tab_device_of(
        &self,
        thread: &ServerThread,
        panel: &own_panel::ThreadPanel,
    ) -> Option<DeviceKey> {
        let players = &self.floating.players;
        let open: Vec<DeviceKey> = devices::open_on(self.device_state(), &thread.id)
            .map(DeviceKey::of_session)
            .filter(|device| !players.is_put_away(thread, device))
            .collect();
        let on_card = |device: &DeviceKey| players.floats(thread, &Source::Device(device.clone()));
        let free: Vec<_> = open
            .iter()
            .filter(|device| !on_card(device))
            .cloned()
            .collect();
        let shown = panel.device_shown.as_ref();
        let wanted = panel.device_wanted.as_ref();
        let picked = self.user_devices.picked(&thread.id);
        devices::shown_device(&free, [wanted, shown, picked]).or_else(|| {
            let waiting = |device: &DeviceKey| {
                self.floating.is_waiting(thread, device) && !players.is_put_away(thread, device)
            };
            let kept = panel.device_kept.as_ref();
            let kept = kept.filter(|kept| open.contains(kept) || waiting(kept));
            let kept = kept.or(shown.filter(|shown| !on_card(shown) && waiting(shown)));
            let has_tab = panel.tabs.contains(&PanelTab::Tool(ToolTab::Device));
            kept.filter(|_| has_tab).cloned()
        })
    }

    /// What draws the device the panel's tab is for.
    pub(super) fn tab_device_panel(&self) -> Option<&Entity<DevicePanel>> {
        self.device_panel(&self.tab_device()?)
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
        self.sync_devices(cx);
        let tab = self.tab_device();
        let thread = self.thread_key();
        let mut shown = Vec::from_iter(tab.clone());
        if let Some(thread) = &thread {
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
        self.show_device_tab(tab, cx);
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
            // The devices stay open on the server, and the list offers to
            // open them again.
            this.put_away_tab_devices(false, cx);
            this.follow_devices(cx);
            this.open_device_tab(cx);
            cx.notify();
        });
        let close = cx.subscribe(&panel, |this, _, _: &CloseDevicePanel, cx| {
            this.close_panel_tab(&PanelTab::Tool(ToolTab::Device), cx);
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
    /// closes its tab. The tab stays when the server's word that the device is
    /// gone came first, and it shows another one by now.
    fn powered_off(&mut self, thread: &ServerThread, device: &DeviceKey, cx: &mut Context<Self>) {
        // The device is off; closing the tab closes nothing more.
        self.user_devices.forget(&thread.id, device);
        self.forget_device(thread, device, cx);
        let tab = PanelTab::Tool(ToolTab::Device);
        let moved_on = |this: &Self| {
            let shown = this.tab_device_of(thread, &this.panel);
            shown.is_some_and(|shown| shown != *device)
        };
        if self.thread_key().as_ref() == Some(thread) {
            if moved_on(self) {
                self.follow_devices(cx);
            } else {
                self.let_go(&tab, cx);
            }
        } else if self.servers.is_active(&thread.server) {
            self.on_panel_of(Owner::Thread(thread.id.clone()), cx, |this, _| {
                if !moved_on(this) {
                    this.panel.devices = None;
                    this.panel.tabs.close(&tab);
                }
            });
        }
        // It goes with the next state, unless that came first. One the agent
        // opens after that is a new one, and shows.
        let still_open = devices::open_on(self.device_state(), &thread.id)
            .any(|session| DeviceKey::of_session(session) == *device);
        let players = &mut self.floating.players;
        if still_open {
            players.put_away(thread.clone(), device.clone(), None, true);
        } else {
            players.bring_back(thread, device);
        }
    }

    /// Lets go of the device tab and what it shows.
    pub(super) fn let_go_of_devices(&mut self, cx: &mut Context<Self>) {
        self.panel.devices = None;
        self.put_away_tab_devices(true, cx);
        self.follow_devices(cx);
    }

    /// Closes the device the tab shows, as [`Self::put_away_device`] does, and
    /// keeps the thread's others from taking its place there. They stay open
    /// on the server.
    fn put_away_tab_devices(&mut self, letting_go: bool, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_key() else {
            return;
        };
        let shown = self.tab_device();
        if let Some(device) = &shown {
            self.put_away_device(device, letting_go, cx);
        }
        let others: Vec<_> = devices::open_on(self.device_state(), &thread.id)
            .map(DeviceKey::of_session)
            .filter(|device| shown.as_ref() != Some(device))
            .filter(|device| !self.floats_now(&Source::Device(device.clone())))
            .collect();
        for device in others {
            self.put_away_device(&device, false, cx);
        }
        self.panel.device_wanted = None;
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
        self.floating.put_away(thread, device.clone(), closing);
        if users {
            self.close_window_of(device, cx);
        }
    }

    /// Has nothing wait for `device`, which the user turned off for every
    /// thread of the active server.
    fn forget_stopped(&mut self, device: &DeviceKey, cx: &mut Context<Self>) {
        let Some(server) = self.servers.active_key().cloned() else {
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
