//! What draws the devices of the thread on screen, in the panel or apart from it, and what
//! else has to do with them. Which there are, the state says.

use gpui_kit::{Entity, Subscription, WeakEntity};
use tern_devices::DeviceKey;
use tern_devices_view::device_panel::DevicePanel;
use tern_devices_view::device_setup::DeviceSetup;
#[cfg(target_os = "macos")]
use tern_devices_view::mac_app_panel::MacAppPanel;

use crate::state::ServerId;
use crate::workspace::mini_player::Floating;

/// A device the thread on screen shows, in the panel, on its card or in a
/// window of its own, and what draws it there.
pub(in crate::workspace) struct ShownDevice {
    pub(in crate::workspace) device: DeviceKey,
    pub(in crate::workspace) panel: Entity<DevicePanel>,
    pub(in crate::workspace) _events: [Subscription; 6],
}

pub(in crate::workspace) struct Devices {
    /// In the order they came to show.
    pub(in crate::workspace) shown: Vec<ShownDevice>,
    /// The setup of a server's devices, while it is open, and which server's.
    pub(in crate::workspace) setup: Option<(ServerId, WeakEntity<DeviceSetup>)>,
    /// What draws the card of the thread on screen and the window of a screen.
    pub(in crate::workspace) floating: Floating,
    /// The mirror of another Mac app's window, one for every thread, while a tab, a card or
    /// a window of its own shows it.
    #[cfg(target_os = "macos")]
    pub(in crate::workspace) mac_app: Option<Entity<MacAppPanel>>,
}

impl Devices {
    pub(in crate::workspace) fn new() -> Self {
        Self {
            shown: Vec::new(),
            setup: None,
            floating: Floating::default(),
            #[cfg(target_os = "macos")]
            mac_app: None,
        }
    }

    /// Drops what draws the devices that are not in `open`, and gives those of it that
    /// nothing draws yet.
    pub(in crate::workspace) fn keep(&mut self, mut open: Vec<DeviceKey>) -> Vec<DeviceKey> {
        self.shown.retain(|shown| open.contains(&shown.device));
        open.retain(|device| self.panel(device).is_none());
        open
    }

    /// What draws `device`, if the thread on screen shows it.
    pub(in crate::workspace) fn panel(&self, device: &DeviceKey) -> Option<&Entity<DevicePanel>> {
        let mut shown = self.shown.iter();
        shown
            .find(|shown| &shown.device == device)
            .map(|shown| &shown.panel)
    }
}
