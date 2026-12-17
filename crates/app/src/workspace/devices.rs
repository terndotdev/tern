//! The device tab and its setup: listing the server's devices, opening one
//! for the thread on screen, and closing what the user opened.

use std::rc::Rc;

use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::server::{self as device_server, DeviceCall, DeviceEvent, Watch};
use tern_devices::{self as devices, DeviceKey};
use tern_protocol::device::{DeviceCloseInput, DeviceServiceState};

use super::*;
use tern_devices_view::device_list::{DeviceList, DeviceListEvent, SetUpDevices};
use tern_devices_view::device_panel::{CloseDevicePanel, PanelDevice, PowerOffDevice, ShowDevices};
use tern_devices_view::device_setup::{DeviceSetup, SetupDone};

impl Workspace {
    /// Applies what the server at `from` reported of its devices. Only the
    /// active server's followed device reaches its panel.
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
                    self.follow_device(cx);
                    self.update_host_diagnostics(cx);
                }
            }
            _ if !active => {}
            DeviceEvent::Screen(device, screen) => {
                if let Some(panel) = self.device_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_screen(screen, cx));
                }
            }
            DeviceEvent::Status(device, status) => {
                if let Some(panel) = self.device_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_status(status, cx));
                }
            }
            #[cfg(target_os = "macos")]
            DeviceEvent::Frame(device, frame) => {
                // Only the panel draws again, not the rest of the window.
                if let Some(panel) = self.device_panel(&device) {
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
        self.make_device_list(cx);
        self.sync_devices(cx);
        if let Some((list, _)) = &self.panel.devices {
            list.update(cx, |list, cx| list.probe(cx));
        }
        // A device floating over the conversation comes into the tab.
        if let (Some(thread), Some((device, _, _))) = (self.selected.clone(), &self.device) {
            let device = device.clone();
            self.unfloat_device(&thread, &device);
            self.sync_player(cx);
        }
        self.panel
            .tabs
            .open(PanelTab::Tool(ToolTab::Device), &prefs::get(cx).panel_tools);
        cx.notify();
    }

    /// Puts the device tab in the panel of `thread`, which is not on screen.
    /// It is told its devices as the thread comes back.
    pub(super) fn place_devices(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        self.make_device_list(cx);
        // Else the tab goes again as the thread shows with its device
        // floating over the conversation.
        let floating: Vec<String> = self
            .device_state()
            .sessions
            .iter()
            .filter(|session| &session.thread_id == thread)
            .map(|session| session.device_id.clone())
            .collect();
        for device in floating {
            self.unfloat_device(thread, &device);
        }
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
                DeviceListEvent::Opened(thread, device) => {
                    this.user_devices
                        .retain(|(opened, key)| !(opened == thread && key == device));
                    this.user_devices.push((thread.clone(), device.clone()));
                    // The state with its session can come first, and float it.
                    this.unfloat_device(thread, &device.device_id);
                    // It may open after the user left the thread.
                    let device = device.device_id.clone();
                    this.on_panel_of(Owner::Thread(thread.clone()), cx, |this, _| {
                        this.panel.closed_device.take_if(|closed| *closed == device);
                    });
                    this.follow_device(cx);
                }
            });
            self.panel.devices = Some((list, events));
        }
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
    pub(super) fn user_opened(&self, device: &str) -> bool {
        self.selected.as_ref().is_some_and(|thread| {
            self.user_devices
                .iter()
                .any(|(opened, key)| opened == thread && key.device_id == device)
        })
    }

    /// The device the user picked on the thread on screen, if any.
    fn picked_device(&self) -> Option<&DeviceKey> {
        let thread = self.selected.as_ref()?;
        self.user_devices
            .iter()
            .rev()
            .find(|(opened, _)| opened == thread)
            .map(|(_, key)| key)
    }

    /// Shows the device the selected thread has open, following it as the
    /// agent or the user opens, closes or turns it. Without one the tab
    /// shows the list while the user keeps it open, or goes.
    pub(super) fn follow_device(&mut self, cx: &mut Context<Self>) {
        self.sync_devices(cx);
        let session = self.selected.as_ref().and_then(|thread| {
            devices::shown_session(self.device_state(), thread, self.picked_device())
        });
        let host_id = session.map(|session| session.host_id.clone());
        let wanted = session.map(|session| Watch {
            device: session.device_id.clone(),
            platform: session.platform,
        });
        // A device whose tab the user closed stays closed until the thread
        // opens another, or none.
        let wanted_id = wanted.as_ref().map(|watch| watch.device.clone());
        if self.panel.closed_device.is_some() && self.panel.closed_device != wanted_id {
            self.panel.closed_device = None;
        }
        let wanted =
            wanted.filter(|watch| self.panel.closed_device.as_ref() != Some(&watch.device));
        let shown = self.device.as_ref().map(|(device, _, _)| device.clone());
        if wanted.as_ref().map(|watch| &watch.device) == shown.as_ref() {
            self.show_device_tab(cx);
            return;
        }
        if let Some(backend) = self.backend() {
            device_server::watch(backend, wanted.clone());
        }
        let backend = self.backend().cloned();
        self.device = wanted.map(|watch| {
            let device = watch.device.clone();
            let state = self.device_state();
            let name = state
                .devices
                .iter()
                .find(|row| row.id == device)
                .map(|row| row.name.clone())
                .unwrap_or_else(|| tern_devices_view::text::t(cx).device.into());
            let host_id = host_id.unwrap_or_default();
            let host_kind = state.host(&host_id).map(|host| host.kind);
            let host_diagnostics = host_diagnostics(state, &host_id);
            let shown = PanelDevice {
                name,
                id: device.clone(),
                platform: watch.platform,
                host_id,
                host_kind,
                host_diagnostics,
            };
            let panel = cx.new(|cx| DevicePanel::new(shown, backend, cx));
            let input = cx.subscribe(&panel, |this, _, DeviceInput(message), _| {
                if let Some(backend) = this.backend() {
                    device_server::send_input(backend, message.clone());
                }
            });
            let float = cx.subscribe(
                &panel,
                |this, panel, _: &tern_devices_view::place::Float, cx| {
                    if let Some(source) = this.device_source(&panel) {
                        this.float(source, cx);
                    }
                },
            );
            let open = cx.subscribe(
                &panel,
                |this, panel, _: &tern_devices_view::place::OpenWindow, cx| {
                    if let Some(source) = this.device_source(&panel) {
                        this.toggle_window(source, cx);
                    }
                },
            );
            let list = cx.subscribe(&panel, |this, _, _: &ShowDevices, cx| {
                // The device stays open on the server, and the list offers
                // to open it again.
                this.panel.closed_device = this.device.take().map(|(device, _, _)| device);
                if let Some(backend) = this.backend() {
                    device_server::watch(backend, None);
                }
                this.show_devices(cx);
                this.sync_player(cx);
            });
            let close = cx.subscribe(&panel, |this, _, _: &CloseDevicePanel, cx| {
                this.close_panel_tab(&PanelTab::Tool(ToolTab::Device), cx);
            });
            let power_off = cx.subscribe(&panel, |this, panel, _: &PowerOffDevice, cx| {
                this.power_off_device(panel, cx);
            });
            (device, panel, [input, float, open, list, close, power_off])
        });
        self.show_device_tab(cx);
        self.sync_player(cx);
        cx.notify();
    }

    /// Closes the device the tab shows and turns it off, then closes the
    /// tab, as upstream's "Power off device". A failure shows in the panel.
    fn power_off_device(&mut self, panel: Entity<DevicePanel>, cx: &mut Context<Self>) {
        let (Some(backend), Some(thread), Some((device, _, _))) =
            (self.backend(), self.selected.clone(), &self.device)
        else {
            return;
        };
        let Some(session) = self
            .device_state()
            .sessions
            .iter()
            .find(|session| session.thread_id == thread && &session.device_id == device)
        else {
            return;
        };
        let input = DeviceCloseInput {
            host_id: session.host_id.clone(),
            thread_id: thread.clone(),
            device_id: session.device_id.clone(),
            shutdown: Some(true),
        };
        let device = device.clone();
        let closing = device_server::call(backend, DeviceCall::Close(input));
        cx.spawn(async move |this, cx| {
            let result = closing.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    // The device is off; closing the tab closes nothing more.
                    this.user_devices
                        .retain(|(opened, key)| !(opened == &thread && key.device_id == device));
                    let tab = PanelTab::Tool(ToolTab::Device);
                    if this.selected.as_ref() == Some(&thread) {
                        this.let_go(&tab, cx);
                    } else {
                        this.on_panel_of(Owner::Thread(thread), cx, |this, _| {
                            this.panel.devices = None;
                            this.panel.tabs.close(&tab);
                        });
                    }
                }
                Err(error) => panel.update(cx, |panel, cx| panel.set_error(&error, cx)),
            });
        })
        .detach();
    }

    /// Lets go of the device tab. A device the user opened on the thread
    /// closes on the server, as closing it means; one the agent opened
    /// stays open there and closed here until the thread opens another.
    pub(super) fn let_go_of_devices(&mut self) {
        self.panel.devices = None;
        let Some((device, _, _)) = self.device.take() else {
            return;
        };
        if let Some(backend) = self.backend() {
            device_server::watch(backend, None);
        }
        let opened = self.selected.as_ref().and_then(|thread| {
            let at = self
                .user_devices
                .iter()
                .position(|(opened, key)| opened == thread && key.device_id == device)?;
            Some(self.user_devices.remove(at))
        });
        match opened {
            Some((thread, key)) => {
                if let Some(backend) = self.backend() {
                    let input = DeviceCloseInput {
                        host_id: key.host_id,
                        thread_id: thread,
                        device_id: key.device_id,
                        shutdown: None,
                    };
                    // The session's end arrives with the next state.
                    drop(device_server::call(backend, DeviceCall::Close(input)));
                }
            }
            None => self.panel.closed_device = Some(device),
        }
    }
}

/// What the server says of the host `host_id`, which the device's tools
/// show, as upstream's `DevicePanel` finds it.
fn host_diagnostics(state: &DeviceServiceState, host_id: &str) -> Option<String> {
    devices::diagnostics(state)
        .into_iter()
        .find(|diagnostic| diagnostic.host_id == host_id)
        .map(|diagnostic| diagnostic.detail)
}

impl Workspace {
    /// Tells the device panel what the server now says of its host.
    fn update_host_diagnostics(&mut self, cx: &mut Context<Self>) {
        let Some((_, panel, _)) = &self.device else {
            return;
        };
        let host_id = panel.read(cx).host_id().to_owned();
        let diagnostics = host_diagnostics(self.device_state(), &host_id);
        panel.update(cx, |panel, cx| panel.set_host_diagnostics(diagnostics, cx));
    }
}
