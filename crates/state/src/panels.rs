//! The panel beside the conversation. Each thread has one of its own, and so has the
//! new thread of each project. The panels of the server on screen stay while other
//! threads show, until their thread or project is gone.

use std::time::Instant;

use tern_conversation::file_save::SaveTarget;
use tern_core::Unique;
use tern_core::panel::owners::{Came, Keep, Owner};
use tern_core::panel::{PanelMode, PanelTab, Tabs, ToolLayout, ToolTab};
use tern_devices::DeviceKey;
use tern_devices::device_tabs::{DeviceTabs, Known, Opening};
use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::{ProjectId, ThreadId};

use super::browsers::{BrowserChange, Browsers};
use super::open_files::{FileId, FilesTab, OpenFile, OpenFileChange, OpenFiles};
use super::place::{Place, Where};
use super::{Effect, Out, Server, State};

/// One panel, from when its thread or new thread first has it until that is gone. A new
/// thread keeps it as it becomes a thread, and the project's next one gets another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot(Unique);

/// One panel: its tabs and what goes with them. What the tabs show, the window holds by
/// the slot.
pub struct Panel {
    slot: Slot,
    tabs: Tabs,
    /// How much room it had as its thread left the screen. While it is on screen the
    /// preferences say ([`PanelPrefs`]).
    mode: PanelMode,
    /// The folder of the stash that its Changes tab shows, if it shows one.
    stash_folder: Option<String>,
    /// The files that its tabs show.
    files: OpenFiles,
    browsers: Browsers,
    /// What it knows of the devices with tabs of their own.
    device_tabs: DeviceTabs,
    /// For a thread that the lists leave out, the one it was opened from, which it goes
    /// with.
    opened_from: Option<ThreadId>,
    /// Which of the tabs that start a new subagent is open, as another can take its place.
    new_subagent: Option<Unique>,
}

impl Keep for Panel {
    fn new() -> Self {
        Self {
            slot: Slot(Unique::fresh()),
            tabs: Tabs::default(),
            mode: PanelMode::default(),
            stash_folder: None,
            files: OpenFiles::none(),
            browsers: Browsers::none(),
            device_tabs: DeviceTabs::default(),
            opened_from: None,
            new_subagent: None,
        }
    }

    fn holds_anything(&self) -> bool {
        !self.tabs.is_empty()
            || self.tabs.is_shown()
            || self.device_tabs.holds_anything()
            || self.opened_from.is_some()
    }
}

impl Panel {
    pub fn slot(&self) -> Slot {
        self.slot
    }

    /// The open tabs, which of them shows, and whether the panel does.
    pub fn tabs(&self) -> &Tabs {
        &self.tabs
    }

    pub fn device_tabs(&self) -> &DeviceTabs {
        &self.device_tabs
    }

    /// The file in `tab`, if that shows one.
    pub fn file(&self, tab: &PanelTab) -> Option<&OpenFile> {
        self.files.in_tab(tab)
    }

    /// The Files tabs, in the order they opened.
    pub fn files_tabs(&self) -> &[FilesTab] {
        self.files.trees()
    }

    /// The tab that the file at `path` goes to once it is read.
    pub fn tab_for_file(&self, path: &str) -> PanelTab {
        self.files.tab_for(path)
    }

    pub(super) fn files(&self) -> &OpenFiles {
        &self.files
    }

    pub(super) fn files_mut(&mut self) -> &mut OpenFiles {
        &mut self.files
    }

    pub(super) fn tabs_and_files(&mut self) -> (&mut Tabs, &mut OpenFiles) {
        (&mut self.tabs, &mut self.files)
    }

    pub(super) fn browsers(&self) -> &Browsers {
        &self.browsers
    }

    pub(super) fn tabs_and_browsers(&mut self) -> (&mut Tabs, &mut Browsers) {
        (&mut self.tabs, &mut self.browsers)
    }

    /// For a thread that the lists leave out, the one it was opened from.
    pub fn opened_from(&self) -> Option<&ThreadId> {
        self.opened_from.as_ref()
    }

    pub(super) fn new_subagent(&self) -> Option<Unique> {
        self.new_subagent
    }

    pub(super) fn open_from(&mut self, parent: Option<ThreadId>) {
        self.opened_from = parent;
    }

    pub(super) fn stash_folder(&self) -> Option<&str> {
        self.stash_folder.as_deref()
    }

    pub(super) fn show_stash_of(&mut self, folder: Option<String>) {
        self.stash_folder = folder;
    }

    /// Makes the tabs of terminals those of `terminals`. A panel that was open to pick
    /// what to open stays so: it only comes here to get one.
    pub(super) fn show_terminals(&mut self, terminals: &[String]) {
        self.tabs.show_terminals(terminals);
    }

    /// Has the tab of this side chat and of no other.
    pub(super) fn show_side_chat(&mut self, shown: Option<ThreadId>, hidden: &ToolLayout) {
        let shown = shown.map(PanelTab::SideChat);
        self.tabs
            .close_where(|tab| matches!(tab, PanelTab::SideChat(_)) && Some(tab) != shown.as_ref());
        if let Some(tab) = shown.filter(|tab| !self.tabs.contains(tab)) {
            self.tabs.open(tab, hidden);
        }
    }

    pub(super) fn change(&mut self, change: TabChange, hidden: &ToolLayout) {
        match change {
            TabChange::Open(tab) => {
                self.tabs.open(tab, hidden);
            }
            TabChange::Activate(tab) => {
                self.tabs.activate(&tab);
            }
            TabChange::Turned(tab) => {
                self.tabs.activate(&tab);
                self.device_tabs.turned_to_tab();
            }
            TabChange::Close(tab) => {
                if tab == PanelTab::Tool(ToolTab::Changes) {
                    self.stash_folder = None;
                }
                self.browsers.close(&tab);
                self.tabs.close(&tab);
            }
            TabChange::Replace { old, new } => {
                self.tabs.replace(&old, new);
            }
            TabChange::Toggle => self.tabs.toggle_collapsed(),
            // The state does these, as they take or give more than the tabs: which devices the
            // user opened, the edits of files, and which browser tab opened.
            TabChange::Device(_) | TabChange::Files(_) | TabChange::Browser(_) => {}
        }
        if !self.tabs.contains(&PanelTab::NewSubagent) {
            self.new_subagent = None;
        } else if self.new_subagent.is_none() {
            self.new_subagent = Some(Unique::fresh());
        }
    }

    /// `from_list` are those of its devices that the user opened, and `said` what the server
    /// says of all, with the panel's thread.
    pub(super) fn change_device(
        &mut self,
        change: DeviceChange,
        from_list: &[DeviceKey],
        said: Option<(&ThreadId, &DeviceServiceState)>,
        hidden: &ToolLayout,
    ) {
        let (tabs, devices) = (&mut self.tabs, &mut self.device_tabs);
        match change {
            DeviceChange::Follow {
                open,
                may_show_panel,
            } => {
                let opening = Opening {
                    layout: hidden,
                    may_show_panel,
                };
                devices.follow(tabs, &open, opening, |device| from_list.contains(device));
            }
            DeviceChange::Want { device, for_list } => devices.want(device, for_list),
            DeviceChange::KnowAgain => {
                if let Some((thread, now)) = said {
                    devices.know_again(thread, now);
                }
            }
            DeviceChange::Keep(device) => devices.keep(device),
            DeviceChange::StopKeeping => devices.stop_keeping(),
            DeviceChange::Forget(device) => devices.forget(&device),
            DeviceChange::Close(device) => devices.close(&device, tabs),
            DeviceChange::Drawn => devices.note_shown(tabs),
        }
    }
}

/// What the preferences say of the panels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelPrefs {
    /// The tools the user hid, which open no tab.
    pub hidden: ToolLayout,
    /// How much room the one on screen has.
    pub mode: PanelMode,
}

/// What becomes of the panels.
pub enum PanelChange {
    /// The first message of the new thread in this project starts it as this one, which
    /// takes the panel along once it has one.
    Starts {
        project: ProjectId,
        thread: ThreadId,
    },
    /// Something comes to the panel of this owner, who may have none yet.
    Wanted(Owner),
    /// The preferences say something else.
    Prefs(PanelPrefs),
    /// The window left what the rows no longer have, so the panels of that go. For now
    /// the window says so, until the state leaves a thread that is gone by itself.
    RowsLeft,
    /// A refresh found that the user may edit these files, at this place, or no longer.
    Editable(Vec<FileId>, Option<SaveTarget>),
    /// This tab closes in every panel, as what it shows is one for the whole window.
    CloseEverywhere(PanelTab),
    /// The tabs of this panel change. Where there is no such panel, its thread or project
    /// is gone, and what was to show there or to go from it is gone with it.
    In(Slot, TabChange),
}

pub enum TabChange {
    /// Shows this tab, which joins the others unless the user hid its tool.
    Open(PanelTab),
    /// Shows this tab, if it is open.
    Activate(PanelTab),
    /// The user turned to this tab.
    Turned(PanelTab),
    Close(PanelTab),
    /// Puts a tab in the place of another.
    Replace {
        old: PanelTab,
        new: PanelTab,
    },
    /// Puts the panel away with its tabs, or brings it back.
    Toggle,
    Device(DeviceChange),
    Files(OpenFileChange),
    Browser(BrowserChange),
}

/// What becomes of the tabs of devices.
pub enum DeviceChange {
    /// The devices that get a tab of their own. The others lose theirs.
    Follow {
        open: Vec<DeviceKey>,
        /// Whether a panel that is put away may open for one.
        may_show_panel: bool,
    },
    /// The user asked to see this one in the panel.
    Want {
        device: Known,
        for_list: bool,
    },
    /// The panel's thread opened a device, which can be one that is back with another id.
    KnowAgain,
    /// The tab of this one stays while it floats.
    Keep(DeviceKey),
    StopKeeping,
    /// The user floated or closed this one.
    Forget(DeviceKey),
    /// The user closed this one or turned it off, so its tab goes.
    Close(DeviceKey),
    /// The panel on screen was drawn with the tab that shows now.
    Drawn,
}

/// What the window does as another panel comes on screen.
#[derive(Debug, PartialEq, Eq)]
pub struct PanelCame {
    /// The one that was on screen.
    pub left: Slot,
    /// How much room the one that came gets.
    pub mode: PanelMode,
}

impl State {
    /// Opens the panel on screen, which has no tab yet, to pick what to open.
    pub(super) fn open_empty_panel(&mut self) {
        let panel = self.on_screen.panels_mut().shown_mut();
        panel.tabs.toggle_collapsed();
    }

    /// Goes to `place` with its panel, whose owner may have none yet. The last edits of the
    /// open files are written.
    pub(super) fn go(&mut self, place: Place, now: Instant, out: &mut Out) {
        self.on_screen.go(place);
        self.note_stashes_may_show();
        let owner = match self.on_screen.place().name() {
            Where::Nothing => Owner::Nothing,
            Where::Thread(thread) => Owner::Thread(thread),
            Where::Draft(project) => Owner::Draft(project),
        };
        let mode = self.window.panel_prefs().mode;
        let at_launch = self.window.panel_at_launch();
        let panels = self.on_screen.panels_mut();
        if *panels.on_screen() == owner {
            return;
        }
        self.save_all_left(now, out);
        let panels = self.on_screen.panels_mut();
        let (left, was_shown) = (panels.shown().slot, panels.shown().tabs.is_shown());
        panels.shown_mut().mode = mode;
        let came = panels.show(owner.clone());
        if let Some(mode) = at_launch {
            if came == Came::New && was_shown {
                // The panel left open at the last quit opens on the first thread on
                // screen.
                let panel = panels.shown_mut();
                panel.tabs.toggle_collapsed();
                panel.mode = mode;
            }
            if owner != Owner::Nothing {
                // The thread took the panel of the empty screen along.
                panels.retain(|owner, _| *owner != Owner::Nothing);
                self.window.panel_launched();
            }
        }
        let panel = self.panel();
        let mode = match (panel.tabs.is_shown(), panel.mode) {
            (false, _) => PanelMode::Collapsed,
            (true, PanelMode::Collapsed) => PanelMode::Expanded,
            (true, mode) => mode,
        };
        self.window.set_panel_mode(mode);
        self.note_taken(came, owner, out);
        out.effects
            .push(Effect::PanelCame(PanelCame { left, mode }));
    }

    /// Has what the new thread asked for go with its panel, if that `came` to the thread it
    /// became, `owner`.
    fn note_taken(&mut self, came: Came, owner: Owner, out: &mut Out) {
        if let (Came::Started(project), Owner::Thread(thread)) = (came, owner) {
            self.on_screen.files_mut().start(&project, &thread);
            out.effects.push(Effect::PanelTaken { project, thread });
        }
    }

    pub(super) fn change_panels(&mut self, change: PanelChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        let hidden = self.window.panel_prefs().hidden;
        match change {
            PanelChange::Starts { project, thread } => {
                self.on_screen.panels_mut().start(project, thread);
            }
            PanelChange::Wanted(owner) => {
                let panels = self.on_screen.panels_mut();
                // One that nothing came to last time.
                panels.drop_empty();
                let came = panels.make(&owner);
                self.note_taken(came, owner, &mut out);
            }
            PanelChange::Prefs(prefs) => self.window.prefer_panel(prefs),
            PanelChange::RowsLeft => {
                self.drop_gone_panels();
                let left: Vec<Slot> = self.panels().map(|(_, panel)| panel.slot).collect();
                self.stop_search_if(|slot| !left.contains(&slot), &mut out);
            }
            PanelChange::Editable(files, target) => self.set_editable(&files, target.as_ref()),
            PanelChange::CloseEverywhere(tab) => {
                for (_, panel) in self.on_screen.panels_mut().iter_mut() {
                    panel.change(TabChange::Close(tab.clone()), &hidden);
                }
            }
            PanelChange::In(slot, TabChange::Files(change)) => {
                return self.change_open_files(slot, change, now);
            }
            PanelChange::In(slot, TabChange::Device(change)) => {
                self.change_device_tabs(slot, change, &hidden);
            }
            PanelChange::In(slot, TabChange::Browser(change)) => {
                let panel = self.panel_mut(slot);
                out.reply = panel.and_then(|panel| panel.change_browsers(change, &hidden));
            }
            PanelChange::In(slot, change) => {
                // A terminal that the user is brought to gets the keys at once, so it
                // needs its view before the update ends.
                let brings_keys = matches!(change, TabChange::Activate(PanelTab::Terminal(_)));
                let ends_search =
                    matches!(change, TabChange::Close(PanelTab::Tool(ToolTab::Search)));
                let closed = match &change {
                    TabChange::Close(tab) => {
                        self.panel_mut(slot).and_then(|panel| panel.close_file(tab))
                    }
                    TabChange::Open(_)
                    | TabChange::Activate(_)
                    | TabChange::Turned(_)
                    | TabChange::Replace { .. }
                    | TabChange::Toggle
                    | TabChange::Device(_)
                    | TabChange::Files(_)
                    | TabChange::Browser(_) => None,
                };
                if matches!(change, TabChange::Close(PanelTab::NewSubagent))
                    && let Some(Owner::Thread(parent)) = self.owner_at(slot).cloned()
                {
                    self.window.subagents_mut().tab_closed(&parent);
                }
                if let Some(panel) = self.panel_mut(slot) {
                    panel.change(change, &hidden);
                }
                self.leave_files(closed, now, &mut out);
                if ends_search {
                    self.stop_search_if(|search| search == slot, &mut out);
                }
                if brings_keys {
                    self.show_panel_terminal();
                }
            }
        }
        out
    }

    /// Drops the panels put away whose thread or project the server on screen no longer
    /// has. Until its list is whole, one that is not on it may still be there.
    fn drop_gone_panels(&mut self) {
        let Some(server) = self.servers.active() else {
            return;
        };
        let shell = server.shell();
        if !shell.synchronized {
            return;
        }
        let is_listed = |thread: &ThreadId| shell.threads.iter().any(|row| row.id == *thread);
        self.on_screen
            .panels_mut()
            .retain(|owner, panel| match owner {
                Owner::Nothing => true,
                Owner::Thread(thread) => {
                    is_listed(thread) || panel.opened_from.as_ref().is_some_and(is_listed)
                }
                Owner::Draft(project) => shell.projects.iter().any(|row| row.id == *project),
            });
    }

    /// The panel on screen.
    pub fn panel(&self) -> &Panel {
        self.on_screen.panels().shown()
    }

    /// Whose that is.
    pub fn panel_owner(&self) -> &Owner {
        self.on_screen.panels().on_screen()
    }

    /// Every panel with whose it is: the one on screen, then those put away.
    pub fn panels(&self) -> impl Iterator<Item = (&Owner, &Panel)> {
        self.on_screen.panels().iter()
    }

    /// `owner`'s panel, on screen or not, if it has one.
    pub fn panel_of(&self, owner: &Owner) -> Option<&Panel> {
        self.on_screen.panels().of(owner)
    }

    /// The panel at `slot`, while there is one.
    pub fn panel_at(&self, slot: Slot) -> Option<&Panel> {
        let mut panels = self.panels().map(|(_, panel)| panel);
        panels.find(|panel| panel.slot == slot)
    }

    /// Whose that is.
    fn owner_at(&self, slot: Slot) -> Option<&Owner> {
        let mut panels = self.panels();
        panels.find_map(|(owner, panel)| (panel.slot == slot).then_some(owner))
    }

    pub(super) fn panel_mut(&mut self, slot: Slot) -> Option<&mut Panel> {
        let panels = self.on_screen.panels_mut().iter_mut();
        panels
            .map(|(_, panel)| panel)
            .find(|panel| panel.slot == slot)
    }

    /// Whether something can still come to `owner`'s panel: it is on screen, or the
    /// server there has its thread or project.
    pub fn can_have_panel(&self, owner: &Owner) -> bool {
        if owner == self.panel_owner() {
            return true;
        }
        let shell = self.servers.active().map(Server::shell);
        match owner {
            Owner::Nothing => true,
            Owner::Thread(thread) => {
                shell.is_some_and(|shell| shell.threads.iter().any(|row| row.id == *thread))
            }
            Owner::Draft(project) => {
                shell.is_some_and(|shell| shell.projects.iter().any(|row| row.id == *project))
            }
        }
    }

    /// Whether the panel on screen was last drawn with another device in front, for which
    /// [`DeviceChange::Drawn`] is to come.
    pub fn drawn_device_lags(&self) -> bool {
        let panel = self.panel();
        panel.device_tabs.lags(&panel.tabs)
    }
}
