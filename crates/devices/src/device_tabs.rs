//! The devices' tabs in a thread's panel. Each device has one of its own,
//! beside the one of the list, as upstream's `device:<host>:<id>` beside
//! `device`.

use tern_core::panel::{PanelTab, Tabs, ToolLayout, ToolTab};
use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::ThreadId;

use crate::DeviceKey;
use crate::mini_player::Player;
use crate::seat::Identity;

/// The tab of the list to pick a device from. A panel has one at most.
pub const LIST: PanelTab = PanelTab::Tool(ToolTab::Device);

/// The tab of the tools of a device on the card. A panel has one at most.
pub const TOOLS: PanelTab = PanelTab::DeviceTools;

impl DeviceKey {
    /// The device's own tab.
    pub fn tab(&self) -> PanelTab {
        PanelTab::Device {
            host: self.host_id.clone(),
            id: self.device_id.clone(),
        }
    }

    /// The device `tab` is of, if it is one's.
    pub fn of_tab(tab: &PanelTab) -> Option<Self> {
        match tab {
            PanelTab::Device { host, id } => Some(Self {
                host_id: host.clone(),
                device_id: id.clone(),
            }),
            _ => None,
        }
    }
}

/// The devices with a tab in `tabs`, in the order the strip shows them.
pub fn in_tabs(tabs: &Tabs) -> impl Iterator<Item = DeviceKey> + '_ {
    tabs.tabs().iter().filter_map(DeviceKey::of_tab)
}

/// A device the panel remembers, which it knows again after a restart.
#[derive(Debug, Clone)]
pub struct Known {
    device: DeviceKey,
    identity: Identity,
}

impl Known {
    /// `device` of `thread`, of which `state`, what the server says of its devices, tells
    /// more.
    pub fn of(device: &DeviceKey, thread: &ThreadId, state: &DeviceServiceState) -> Self {
        let mut known = Self {
            device: device.clone(),
            identity: Identity::default(),
        };
        known.follow(thread, state);
        known
    }

    /// The device that restarts on its `card`.
    pub fn restarting(device: &DeviceKey, card: &Player) -> Self {
        Self {
            device: device.clone(),
            identity: card.identity().clone(),
        }
    }

    fn follow(&mut self, thread: &ThreadId, state: &DeviceServiceState) {
        if let Some(device) = self.identity.open_on(&self.device, thread, state) {
            self.device = device;
        }
    }
}

/// A device whose tab comes forward once the thread has it open.
#[derive(Debug, Clone)]
struct Coming {
    known: Known,
    /// Whether it takes the place of the list.
    for_list: bool,
    /// Whether the user asked for it. Else it closed while its tab showed,
    /// and comes forward only until the user turns to another tab.
    asked: bool,
}

/// How a device that has no tab yet gets one.
#[derive(Debug, Clone, Copy)]
pub struct Opening<'a> {
    /// Which tools the user hid.
    pub layout: &'a ToolLayout,
    /// Whether a panel that is put away may open for it.
    pub may_show_panel: bool,
}

/// What a panel knows of its devices beside their tabs.
#[derive(Debug, Clone, Default)]
pub struct DeviceTabs {
    /// The device whose tab showed last.
    shown: Option<DeviceKey>,
    /// The device whose tab stays while it floats, since the panel was put
    /// away with it.
    kept: Option<DeviceKey>,
    /// The devices the user asked to see in the panel, which come back
    /// there after a restart.
    wanted: Vec<Known>,
    coming: Option<Coming>,
    /// The device that the tab of the tools is about, which goes on with it
    /// through a restart. It can outlast the tab, and says nothing then.
    tools: Option<Known>,
}

impl DeviceTabs {
    /// Whether the user asked to see any device in the panel, which it has to
    /// remember also without a tab.
    pub fn holds_anything(&self) -> bool {
        !self.wanted.is_empty()
    }

    /// Whether the user asked to see `device` in the panel.
    pub fn is_wanted(&self, device: &DeviceKey) -> bool {
        self.wanted.iter().any(|wanted| wanted.device == *device)
    }

    /// The device whose tab stays while it floats.
    pub fn kept(&self) -> Option<&DeviceKey> {
        self.kept.as_ref()
    }

    /// Keeps the tab of `device`, which floats as the panel is put away.
    pub fn keep(&mut self, device: DeviceKey) {
        self.kept = Some(device);
    }

    /// Lets the tab of the device that floats go.
    pub fn stop_keeping(&mut self) {
        self.kept = None;
    }

    /// Notes that the user asked to see a device in the panel, by a button on it or by
    /// the list, whose place it takes then (`for_list`). The list also stands in for one
    /// that restarts, until it is back.
    pub fn want(&mut self, known: Known, for_list: bool) {
        self.forget(&known.device);
        self.wanted.push(known.clone());
        self.coming = Some(Coming {
            known,
            for_list,
            asked: true,
        });
    }

    /// The device whose tools have the tab in `tabs`, if that is open.
    pub fn tools(&self, tabs: &Tabs) -> Option<&DeviceKey> {
        let tools = self.tools.as_ref().filter(|_| tabs.contains(&TOOLS))?;
        Some(&tools.device)
    }

    /// Shows the tools of a device in their tab, which were another's before if
    /// it is open already.
    pub fn show_tools(&mut self, known: Known, tabs: &mut Tabs, layout: &ToolLayout) {
        self.tools = Some(known);
        tabs.open(TOOLS, layout);
    }

    /// Closes the tab of the tools, unless it is about a device that `floats`.
    pub fn follow_tools(&mut self, tabs: &mut Tabs, floats: impl Fn(&DeviceKey) -> bool) {
        if !self.tools(tabs).is_some_and(floats) {
            self.tools = None;
            tabs.close(&TOOLS);
        }
    }

    /// Takes in that `thread` opened a device. An emulator that restarted can
    /// be back with another id.
    pub fn know_again(&mut self, thread: &ThreadId, state: &DeviceServiceState) {
        let coming = self.coming.as_mut().map(|coming| &mut coming.known);
        let others = coming.into_iter().chain(&mut self.tools);
        for known in self.wanted.iter_mut().chain(others) {
            known.follow(thread, state);
        }
    }

    /// Forgets `device`, which the user floated or closed.
    pub fn forget(&mut self, device: &DeviceKey) {
        self.wanted.retain(|wanted| wanted.device != *device);
        self.kept.take_if(|kept| kept == device);
        self.coming.take_if(|coming| coming.known.device == *device);
    }

    /// Closes the tab of `device`, which the user closed or turned off, or the
    /// list that took its place as the server said first that it was gone.
    pub fn close(&mut self, device: &DeviceKey, tabs: &mut Tabs) {
        let coming = self.coming.take_if(|coming| coming.known.device == *device);
        if coming.is_some_and(|coming| coming.for_list && !coming.asked) {
            tabs.close(&LIST);
        }
        tabs.close(&device.tab());
        self.forget(device);
    }

    /// Whether [`Self::note_shown`] has something new to note.
    pub fn lags(&self, tabs: &Tabs) -> bool {
        let shown = tabs.active().and_then(DeviceKey::of_tab);
        shown.is_some() && self.shown != shown
    }

    /// Notes which tab is in front, as the panel is drawn.
    pub fn note_shown(&mut self, tabs: &Tabs) {
        if let Some(device) = tabs.active().and_then(DeviceKey::of_tab) {
            self.shown = Some(device);
        }
    }

    /// Notes that the user turned to a tab, so a device that closed while its
    /// tab showed does not take the front from it.
    pub fn turned_to_tab(&mut self) {
        self.coming.take_if(|coming| !coming.asked);
    }

    /// The device to go back to: the one shown last, else the last in the
    /// strip.
    pub fn last(&self, tabs: &Tabs) -> Option<DeviceKey> {
        let shown = self.shown.as_ref();
        shown
            .filter(|shown| tabs.contains(&shown.tab()))
            .cloned()
            .or_else(|| in_tabs(tabs).last())
    }

    /// Gives each of `devices` a tab and closes those of the others. A new
    /// tab comes forward when the panel had none of a device's, or when the
    /// user asked for it. The list takes the place of the last device's tab
    /// if the user opened that one from it, as `from_list` says.
    pub fn follow(
        &mut self,
        tabs: &mut Tabs,
        devices: &[DeviceKey],
        opening: Opening<'_>,
        from_list: impl Fn(&DeviceKey) -> bool,
    ) {
        let gone: Vec<_> = in_tabs(tabs)
            .filter(|device| !devices.contains(device))
            .collect();
        for device in gone {
            let tab = device.tab();
            let list = from_list(&device) && in_tabs(tabs).count() == 1 && !tabs.contains(&LIST);
            if tabs.is_active(&tab) && self.coming.is_none() {
                let wanted = self.wanted.iter().find(|wanted| wanted.device == device);
                self.coming = Some(Coming {
                    known: wanted.cloned().unwrap_or(Known {
                        device,
                        identity: Identity::default(),
                    }),
                    for_list: list,
                    asked: false,
                });
            }
            if list {
                tabs.replace(&tab, LIST);
            } else {
                tabs.close(&tab);
            }
        }
        for device in devices {
            let tab = device.tab();
            let coming = self.coming.take_if(|coming| coming.known.device == *device);
            if coming.is_none() && tabs.contains(&tab) {
                continue;
            }
            let forward = coming.is_some() || in_tabs(tabs).next().is_none();
            if coming.is_some_and(|coming| coming.for_list) {
                tabs.replace(&LIST, tab.clone());
            }
            if forward && (opening.may_show_panel || tabs.is_shown()) {
                tabs.open(tab, opening.layout);
            } else if !opening.layout.is_hidden(ToolTab::Device) {
                tabs.open_behind(tab);
            }
        }
    }
}

#[cfg(test)]
mod tests;
