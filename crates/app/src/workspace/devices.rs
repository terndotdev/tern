//! The devices' tabs and the setup: listing the server's devices, opening
//! them for the thread on screen, each in a tab of its own, and closing what
//! the user opened. Which there are and where each shows, the state knows.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use std::rc::Rc;

use gpui_kit::component::notification::{Notification, NotificationDelivery};
use tern_devices::device_tabs::{LIST, TOOLS};
use tern_devices::mini_player::Source;
use tern_devices::server::{self as device_server, DeviceCall, DeviceEvent};
use tern_devices::{self as devices, DeviceKey};
use tern_protocol::device::{DeviceCloseInput, DeviceSession};

use super::stage::ShownDevice;
use super::*;
use crate::state::{DevicesChange, DrawnDevice, OpenPanel};
use tern_devices_view::device_list::{DeviceList, DeviceListEvent, SetUpDevices};
use tern_devices_view::device_panel::{
    CloseDevicePanel, DeviceTools, NoteCame, PanelDevice, PowerOffDevice, ShowDevices,
};
use tern_devices_view::device_setup::{DeviceSetup, SetupDone};

#[cfg(test)]
mod tests;

impl Workspace {
    pub(super) fn change_devices(&mut self, change: DevicesChange, cx: &mut Context<Self>) {
        self.take(Input::Devices(change), cx);
    }

    /// What follows once the state has what the server at `from` says of its devices.
    pub(super) fn devices_came(&mut self, from: &ServerKey, active: bool, cx: &mut Context<Self>) {
        let Some(said) = self.servers().get(from).and_then(state::Server::devices) else {
            return;
        };
        tern_devices_view::device_panel::forget_turned_off(&said.devices, cx);
        self.sync_device_setup(from, cx);
        if active {
            self.sync_devices(cx);
            for shown in &self.stage.devices.shown {
                // The backend can have reconnected while the device stayed open.
                shown.panel.update(cx, |panel, cx| panel.follow(cx));
            }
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

        let note = Notification::error(tern_devices_view::text::t(cx).rail.paste_failed);
        self.say_in_toast(note.id::<PasteFailed>(), cx);
    }

    /// Says in a toast what came of a press on the remote of `source`, such as where a
    /// screenshot is, and whether that `failed`. In the panel its tab says it.
    pub(super) fn say_of_screen(
        &self,
        source: &Source,
        take: impl FnOnce(&mut Context<Self>) -> Option<(SharedString, bool)>,
        cx: &mut Context<Self>,
    ) {
        struct OfScreen;

        if self.state.screen_in_panel().as_ref() == Some(source) {
            return;
        }
        let Some((text, failed)) = take(cx) else {
            return;
        };
        let note = if failed {
            Notification::error(text)
        } else {
            Notification::info(text)
        };
        self.say_in_toast(note.id::<OfScreen>(), cx);
    }

    fn say_in_toast(&self, note: Notification, cx: &mut Context<Self>) {
        let note = note.delivery(NotificationDelivery::InApp);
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
            None => self.change_devices(DevicesChange::Show, cx),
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
            self.change_devices(DevicesChange::ShowList, cx);
        }
    }

    /// The list shows in the panel on screen, as the user or an agent asked for it.
    pub(super) fn device_list_shown(&mut self, cx: &mut Context<Self>) {
        self.sync_devices(cx);
        if let Some(list) = self.device_list() {
            list.update(cx, |list, cx| list.probe(cx));
        }
    }

    /// The list in the panel on screen, while its tab is open.
    fn device_list(&self) -> Option<&Entity<DeviceList>> {
        let (list, _) = self.views()?.devices.as_ref()?;
        Some(list)
    }

    /// Has each of `panels` with the tab of the list hold one.
    pub(super) fn keep_device_lists(&mut self, panels: &[OpenPanel], cx: &mut Context<Self>) {
        for panel in panels.iter().filter(|panel| panel.device_list) {
            let held = &mut self.stage.panels.views_mut(panel.slot).devices;
            if held.is_none() {
                *held = Some(Self::make_device_list(cx));
                // One that is put away is told as its thread comes on screen.
                if panel.slot == self.panel().slot() {
                    self.sync_devices(cx);
                }
            }
        }
    }

    fn make_device_list(cx: &mut Context<Self>) -> (Entity<DeviceList>, Subscription) {
        let this = cx.weak_entity();
        let set_up: SetUpDevices = Rc::new(move |window, cx| {
            // Once the workspace is gone there is nothing to set up.
            let _ = this.update(cx, |this, cx| this.open_device_setup(window, cx));
        });
        let list = cx.new(|_| DeviceList::new(set_up));
        let events = cx.subscribe(&list, |this, _, event, cx| {
            let picked = |thread: &ThreadId, device: &DeviceKey, opens| DevicesChange::Picked {
                thread: thread.clone(),
                device: device.clone(),
                opens,
            };
            let change = match event {
                DeviceListEvent::Opened(thread, device) => picked(thread, device, true),
                DeviceListEvent::Shown(thread, device) => picked(thread, device, false),
                DeviceListEvent::Stopped(device) => DevicesChange::Stopped(device.clone()),
            };
            this.change_devices(change, cx);
        });
        (list, events)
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
                this.change_devices(DevicesChange::Show, cx);
            }
        })
        .detach();
        self.stage.devices.setup = Some((server, setup.downgrade()));
        tern_devices_view::device_setup::open_dialog(setup, window, cx);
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
            self.take_quietly(Input::Devices(DevicesChange::Drawn), cx);
        }
        let in_panel = self.state.screen_in_panel();
        for shown in &self.stage.devices.shown {
            let source = Source::Device(shown.device.clone());
            let on_card =
                conversation && self.state.floats(&source) && in_panel.as_ref() != Some(&source);
            let in_panel = panel && in_panel.as_ref() == Some(&source);
            let drawn = on_card || in_panel || self.state.in_window(&source);
            shown
                .panel
                .update(cx, |panel, cx| panel.set_drawn(drawn, cx));
        }
    }

    /// Keeps what draws each of `drawn`, the devices of the thread on screen, and nothing
    /// for others.
    pub(super) fn keep_devices(&mut self, drawn: Vec<DrawnDevice>, cx: &mut Context<Self>) {
        let devices = drawn.iter().map(|drawn| drawn.device.clone()).collect();
        for device in self.stage.devices.keep(devices) {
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
        for DrawnDevice { device, waits } in drawn {
            if let Some(panel) = self.stage.devices.panel(&device) {
                let in_tab = self.state.tools_device() == Some(&device);
                let shows_in_tab = self.panel().tabs().contains(&device.tab())
                    && !self.state.floats(&Source::Device(device));
                panel.update(cx, |panel, cx| {
                    panel.set_waiting(waits, cx);
                    panel.set_tools_in_tab(in_tab, shows_in_tab, cx);
                });
            }
        }
        self.keep_tools(cx);
    }

    /// Has the tab of the tools draw those of the device it is about now.
    fn keep_tools(&mut self, cx: &mut Context<Self>) {
        let device = self.state.tools_device();
        let panel = device.and_then(|device| self.stage.devices.panel(device));
        let of = self.stage.devices.tools.as_ref();
        if of.map(|tools| tools.read(cx).panel()) == panel {
            return;
        }
        let panel = panel.cloned();
        self.stage.devices.tools = panel.map(|panel| cx.new(|cx| DeviceTools::new(panel, cx)));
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
            move |this, _, _: &tern_devices_view::place::Float, cx| {
                this.change_devices(DevicesChange::Float(source.clone()), cx);
            }
        });
        let open = cx.subscribe(
            &panel,
            move |this, _, _: &tern_devices_view::place::OpenWindow, cx| {
                this.change_devices(DevicesChange::ToggleWindow(source.clone()), cx);
            },
        );
        let list = cx.subscribe(&panel, |this, _, _: &ShowDevices, cx| {
            this.change_devices(DevicesChange::ShowList, cx);
        });
        let tab = device.tab();
        let close = cx.subscribe(&panel, move |this, _, _: &CloseDevicePanel, cx| {
            this.close_panel_tab(&tab, cx);
        });
        let power_off = cx.subscribe(&panel, |this, panel, _: &PowerOffDevice, cx| {
            this.power_off_device(panel, cx);
        });
        let source = Source::Device(device.clone());
        let note = cx.subscribe(&panel, move |this, panel, came: &NoteCame, cx| {
            let sees_tools =
                this.panel().tabs().is_active(&TOOLS) && this.state.shows_tools(&source);
            let take = |cx: &mut Context<Self>| {
                panel.update(cx, |panel, cx| panel.take_note(*came, sees_tools, cx))
            };
            this.say_of_screen(&source, take, cx);
        });
        ShownDevice {
            device,
            panel,
            _events: [input, float, open, list, close, power_off, note],
        }
    }

    /// Closes the device `panel` shows and turns it off, then closes its
    /// tab, as upstream's "Power off device". A failure shows in the panel.
    fn power_off_device(&mut self, panel: Entity<DevicePanel>, cx: &mut Context<Self>) {
        let device = panel.read(cx).device();
        let (Some(backend), Some(thread)) = (self.backend(), self.state.thread_key()) else {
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
                Ok(()) => this.change_devices(DevicesChange::TurnedOff { thread, device }, cx),
                Err(error) => panel.update(cx, |panel, cx| panel.set_error(&error, cx)),
            });
        })
        .detach();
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
