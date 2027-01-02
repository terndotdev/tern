//! What draws the devices of the thread on screen, in the panel or apart from it, and what
//! else has to do with them. Which there are, the state says.

use gpui_kit::{Entity, Subscription, WeakEntity};
use tern_devices::DeviceKey;
use tern_devices::mini_player::Source;
use tern_devices_view::device_panel::{DevicePanel, DeviceTools};
use tern_devices_view::device_setup::DeviceSetup;
#[cfg(target_os = "macos")]
use tern_devices_view::mac_app_panel::MacAppPanel;
use tern_devices_view::mini_player::Screen;

use crate::state::ServerId;
use crate::workspace::mini_player::Player;

/// A device the thread on screen shows, in the panel, on its card or in a
/// window of its own, and what draws it there.
pub(in crate::workspace) struct ShownDevice {
    pub(in crate::workspace) device: DeviceKey,
    pub(in crate::workspace) panel: Entity<DevicePanel>,
    pub(in crate::workspace) _events: [Subscription; 7],
}

pub(in crate::workspace) struct Devices {
    /// In the order they came to show.
    pub(in crate::workspace) shown: Vec<ShownDevice>,
    /// The tools of the device they have a tab for in the panel on screen.
    pub(in crate::workspace) tools: Option<Entity<DeviceTools>>,
    /// The setup of a server's devices, while it is open, and which server's.
    pub(in crate::workspace) setup: Option<(ServerId, WeakEntity<DeviceSetup>)>,
    /// Draws the card of the thread on screen and the window of a screen.
    pub(in crate::workspace) player: Player,
    /// The mirror of another Mac app's window, one for every thread, while a tab, a card or
    /// a window of its own shows it.
    #[cfg(target_os = "macos")]
    pub(in crate::workspace) mac_app: Option<Entity<MacAppPanel>>,
}

impl Devices {
    pub(in crate::workspace) fn new(player: Player) -> Self {
        Self {
            shown: Vec::new(),
            tools: None,
            setup: None,
            player,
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

    /// Everything that a card or a window of its own can show, each with what draws it.
    pub(in crate::workspace) fn screens(&self) -> Vec<(Source, Screen)> {
        let devices = self.shown.iter().map(|shown| {
            let source = Source::Device(shown.device.clone());
            (source, Screen::Device(shown.panel.clone()))
        });
        #[cfg(target_os = "macos")]
        let mac_app = self.mac_app.clone().map(Screen::MacApp);
        #[cfg(not(target_os = "macos"))]
        let mac_app = None;
        let mac_app = mac_app.map(|screen| (Source::MacApp, screen));
        devices.chain(mac_app).collect()
    }

    /// What draws `source`, while there is something that does.
    pub(in crate::workspace) fn screen_of(&self, source: &Source) -> Option<Screen> {
        let mut screens = self.screens().into_iter();
        screens.find_map(|(of, screen)| (of == *source).then_some(screen))
    }

    /// What draws `device`, if the thread on screen shows it.
    pub(in crate::workspace) fn panel(&self, device: &DeviceKey) -> Option<&Entity<DevicePanel>> {
        let mut shown = self.shown.iter();
        shown
            .find(|shown| &shown.device == device)
            .map(|shown| &shown.panel)
    }
}
