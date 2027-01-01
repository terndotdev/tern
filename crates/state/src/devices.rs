//! What the servers say of their devices, and which of them the user opened. Where a
//! thread's devices show besides its panel, on a card or in a window of their own, the
//! window still knows.

use tern_core::panel::ToolLayout;
use tern_core::panel::owners::Owner;
use tern_devices::device_tabs;
use tern_devices::{self as devices, DeviceKey};
use tern_protocol::device::{DeviceCloseInput, DeviceServiceState};
use tern_protocol::ids::ThreadId;

use super::panels::{DeviceChange, Slot};
use super::{Out, Reply, Request, Server, ServerId, State};

/// What becomes of the devices.
pub enum DevicesChange {
    /// This server says which devices it has, and which thread has which open.
    Came {
        server: ServerId,
        devices: Box<DeviceServiceState>,
    },
    /// The user opened this one on this thread from the list.
    Opened { thread: ThreadId, device: DeviceKey },
    /// This one closes on the thread on screen, until it opens there anew.
    /// [`Reply::DeviceClosed`] says what goes with that.
    Closes {
        device: DeviceKey,
        /// Whether the thread lets go of it. One that the user opened closes on the server
        /// too then, as closing it means. One that the agent opened stays there.
        letting_go: bool,
    },
    /// The user turned this one off on this thread, so there is nothing left to close.
    TurnedOff { thread: ThreadId, device: DeviceKey },
    /// The thread on screen shows the devices that have a tab in its panel, and these on its
    /// card or in a window of their own.
    ///
    /// Nothing else has one drawn or no longer drawn. It is not worked out after each input:
    /// as the window goes to a thread that has the same device open, its panel is there
    /// before the device has its tab in that. What draws the device would go between the two
    /// and its picture start over.
    Show { apart: Vec<DeviceKey> },
}

/// What goes with a device that [`DevicesChange::Closes`].
#[derive(Debug, PartialEq, Eq)]
pub struct ClosedDevice {
    /// Whether the thread let go of one that the user opened, which is in no window then
    /// either.
    pub was_users: bool,
    /// Whether the server closes it too.
    pub on_server: bool,
}

impl State {
    /// The devices of the server on screen, or `None` while it said nothing of them. That it
    /// has none is something else.
    pub fn devices(&self) -> Option<&DeviceServiceState> {
        self.servers.active()?.devices()
    }

    /// Whether the user opened `device` on `thread`.
    pub fn user_opened_device(&self, thread: &ThreadId, device: &DeviceKey) -> bool {
        self.window.user_devices().opened(thread, device)
    }

    pub(super) fn change_devices(&mut self, change: DevicesChange) -> Out {
        let mut out = Out::nothing();
        match change {
            DevicesChange::Came { server, devices } => {
                if self.key_of(server).is_some() {
                    self.window.user_devices_mut().follow(&devices);
                }
                if let Some(server) = self.server_mut(server) {
                    server.take_devices(*devices);
                }
            }
            DevicesChange::Opened { thread, device } => {
                self.window.user_devices_mut().open(&thread, &device);
            }
            DevicesChange::TurnedOff { thread, device } => {
                self.window.user_devices_mut().forget(&thread, &device);
            }
            DevicesChange::Show { apart } => self.show_devices(apart),
            DevicesChange::Closes { device, letting_go } => {
                out.reply = self.close_device(device, letting_go, &mut out);
            }
        }
        out
    }

    fn show_devices(&mut self, apart: Vec<DeviceKey>) {
        let shown: Vec<DeviceKey> = match self.selected() {
            Some(_) => device_tabs::in_tabs(self.panel().tabs())
                .chain(apart)
                .collect(),
            None => Vec::new(),
        };
        let open = self.selected().zip(self.devices()).map(|(thread, said)| {
            let open = devices::open_on(said, thread).map(DeviceKey::of_session);
            open.collect::<Vec<_>>()
        });
        let open = open.unwrap_or_default();
        let drawn = self.on_screen.devices_mut();
        // One that may restart keeps what drew it, with the last picture.
        drawn.retain(|device| shown.contains(device));
        for device in shown {
            if open.contains(&device) && !drawn.contains(&device) {
                drawn.push(device);
            }
        }
    }

    fn close_device(
        &mut self,
        device: DeviceKey,
        letting_go: bool,
        out: &mut Out,
    ) -> Option<Reply> {
        let thread = self.selected()?.clone();
        let was_users = letting_go && self.window.user_devices_mut().forget(&thread, &device);
        let server = self.servers.active().filter(|server| {
            let said = server.devices().filter(|_| was_users);
            said.is_some_and(|said| {
                devices::open_on(said, &thread)
                    .any(|session| DeviceKey::of_session(session) == device)
            })
        });
        let on_server = server.is_some();
        if let Some(server) = server {
            // The session's end arrives with the next state.
            let input = DeviceCloseInput {
                host_id: device.host_id.clone(),
                thread_id: thread,
                device_id: device.device_id.clone(),
                shutdown: None,
            };
            let server = server.id();
            out.requests.push(Request::CloseDevice { server, input });
        }
        let slot = self.panel().slot();
        let hidden = self.window.panel_prefs().hidden;
        self.change_device_tabs(slot, DeviceChange::Close(device), &hidden);
        Some(Reply::DeviceClosed(ClosedDevice {
            was_users,
            on_server,
        }))
    }

    /// Changes the tabs of devices in the panel at `slot`, which only a thread's has.
    pub(super) fn change_device_tabs(
        &mut self,
        slot: Slot,
        change: DeviceChange,
        hidden: &ToolLayout,
    ) {
        let mut panels = self.on_screen.panels_mut().iter_mut();
        let found = panels.find(|(_, panel)| panel.slot() == slot);
        let Some((Owner::Thread(thread), panel)) = found else {
            return;
        };
        let users = self.window.user_devices();
        let from_list: Vec<DeviceKey> = device_tabs::in_tabs(panel.tabs())
            .filter(|device| users.opened(thread, device))
            .collect();
        let said = self.servers.active().and_then(Server::devices);
        panel.change_device(change, &from_list, said.map(|said| (thread, said)), hidden);
    }
}
