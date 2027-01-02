//! The tabs of the panel beside the conversation: what is open there, which
//! tab shows, and which of the panel's tools the user hid.
//!
//! A panel holds two kinds of tab, as Orca's right sidebar does. A tool is
//! one of a fixed set of views, and the user can hide one. An item is
//! something opened from the conversation, such as a file, and comes and
//! goes. The tabs of both stay in the order they opened.

use crate::Unique;

pub mod close_key;
pub mod launcher;
pub mod owners;

/// A fixed view the panel can show, at most once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolTab {
    /// The files of the thread's folder.
    Explorer,
    /// The text of the files in the thread's folder.
    Search,
    /// The changes in the thread's folder.
    SourceControl,
    /// What the thread's runs changed, as a diff.
    Changes,
    /// The thread's pull request and its checks.
    PullRequest,
    /// The devices to pick one from. One the thread shows has a tab of its
    /// own, [`PanelTab::Device`].
    Device,
    /// The containers of the Docker engine on this Mac.
    Docker,
}

impl ToolTab {
    /// Every tool once.
    pub const ALL: [ToolTab; 7] = [
        ToolTab::Explorer,
        ToolTab::Search,
        ToolTab::SourceControl,
        ToolTab::Changes,
        ToolTab::PullRequest,
        ToolTab::Device,
        ToolTab::Docker,
    ];

    /// The name settings store.
    pub fn key(self) -> &'static str {
        match self {
            ToolTab::Explorer => "explorer",
            ToolTab::Search => "search",
            ToolTab::SourceControl => "source-control",
            ToolTab::Changes => "changes",
            ToolTab::PullRequest => "pull-request",
            ToolTab::Device => "device",
            ToolTab::Docker => "docker",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.key() == key)
    }
}

/// What a tab shows. Each kind names its item by an id, and two tabs that
/// name the same item are the same tab, so opening it again finds it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PanelTab {
    Tool(ToolTab),
    /// A Files tab, [`ToolTab::Explorer`], by the number it got as
    /// it opened. Each has a tree and shows a file of its own.
    Files(Unique),
    /// A file, by the path the server read it at.
    File(String),
    /// A device the thread has open, by the host it runs on and its id there,
    /// as upstream's `device:<host>:<id>`.
    Device {
        host: String,
        id: String,
    },
    /// The tools of the device that floats over the conversation, without its
    /// screen. There is one, about the device whose tools were asked for last.
    DeviceTools,
    /// A window of another Mac app, mirrored and driven from the panel.
    MacApp,
    /// A browser tab, by the number it got as it opened. The panel keeps as
    /// many as the user opens, as upstream's does.
    Preview(Unique),
    /// A terminal of the thread on screen, by its id, as upstream's terminal
    /// surface. A thread's terminals leave the panel while another thread
    /// shows and come back with it ([`Tabs::show_terminals`]).
    Terminal(String),
    /// A side chat beside the thread on screen, by its thread.
    SideChat(tern_protocol::ids::ThreadId),
    /// A subagent of the thread on screen, by its own thread, which shows
    /// beside its parent as a side chat does. It goes with its parent's
    /// panel, so it leaves while another thread shows and comes back with
    /// its parent.
    Subagent(tern_protocol::ids::ThreadId),
    /// A subagent the user is about to start beside the thread on screen,
    /// until its first message starts it. A panel has one at a time.
    NewSubagent,
}

impl PanelTab {
    /// The tool the tab shows, if it shows one.
    fn tool(&self) -> Option<ToolTab> {
        match self {
            PanelTab::Tool(tool) => Some(*tool),
            PanelTab::Files(_) => Some(ToolTab::Explorer),
            PanelTab::Device { .. } => Some(ToolTab::Device),
            _ => None,
        }
    }

    /// The thread the tab shows a conversation of, beside the one on
    /// screen: a side chat's or a subagent's.
    pub fn thread(&self) -> Option<&tern_protocol::ids::ThreadId> {
        match self {
            PanelTab::SideChat(thread) | PanelTab::Subagent(thread) => Some(thread),
            _ => None,
        }
    }

    /// Whether the tab shows a conversation beside the one on screen: a
    /// side chat's, a subagent's, or a new subagent's.
    pub fn is_conversation(&self) -> bool {
        self.thread().is_some() || *self == PanelTab::NewSubagent
    }
}

/// How much room the panel, or the terminal drawer, has beside the conversation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PanelMode {
    /// None: it is put away.
    #[default]
    Collapsed,
    Expanded,
    /// All of it, in place of the conversation.
    Maximized,
}

impl PanelMode {
    /// The mode of that name in the settings, if there is one.
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "collapsed" => Some(Self::Collapsed),
            "expanded" => Some(Self::Expanded),
            "maximized" => Some(Self::Maximized),
            _ => None,
        }
    }

    /// The name settings store.
    pub fn key(self) -> &'static str {
        match self {
            Self::Collapsed => "collapsed",
            Self::Expanded => "expanded",
            Self::Maximized => "maximized",
        }
    }
}

/// Which of the panel's tools the user hid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolLayout {
    /// Whether each tool is hidden, by its place in [`ToolTab::ALL`].
    hidden: [bool; ToolTab::ALL.len()],
}

impl ToolLayout {
    /// The layout settings name, with the tools in `hidden` hidden. A name
    /// tern does not know, such as one a later version wrote, is passed over.
    pub fn from_keys<'a>(hidden: impl IntoIterator<Item = &'a str>) -> Self {
        let mut layout = Self::default();
        for tool in hidden.into_iter().filter_map(ToolTab::from_key) {
            layout.hide(tool);
        }
        layout
    }

    /// The tools the user hid.
    pub fn hidden(&self) -> impl Iterator<Item = ToolTab> + '_ {
        ToolTab::ALL
            .into_iter()
            .filter(|tool| self.is_hidden(*tool))
    }

    pub fn is_hidden(&self, tool: ToolTab) -> bool {
        self.hidden[slot(tool)]
    }

    pub fn hide(&mut self, tool: ToolTab) {
        self.hidden[slot(tool)] = true;
    }

    pub fn show(&mut self, tool: ToolTab) {
        self.hidden[slot(tool)] = false;
    }
}

/// Where `tool` is in [`ToolTab::ALL`].
fn slot(tool: ToolTab) -> usize {
    ToolTab::ALL
        .iter()
        .position(|other| *other == tool)
        .unwrap_or_default()
}

/// The open tabs, the one that shows, and whether the panel shows. Tabs stay
/// in the order they opened, whatever their kind. Showing a tab shows the
/// panel, and closing the last one hides it. All of this is as upstream's
/// right panel does. The user can show the panel with no tab, to pick what
/// to open, or put it away with its tabs kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tabs {
    open: Vec<PanelTab>,
    /// Where the current tab is in `open`. `None` only when it is empty.
    active: Option<usize>,
    /// The panel shows.
    shown: bool,
}

impl Tabs {
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// The open tabs, in the order the strip shows them.
    pub fn tabs(&self) -> &[PanelTab] {
        &self.open
    }

    /// The tab that shows, none while the panel is put away.
    pub fn active(&self) -> Option<&PanelTab> {
        if !self.shown {
            return None;
        }
        self.current()
    }

    /// Whether the panel shows, with a tab or with none to pick one.
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// Whether the panel is put away with tabs kept in it.
    pub fn is_collapsed(&self) -> bool {
        !self.shown && !self.open.is_empty()
    }

    /// Puts the panel away, keeping its tabs, or brings it back as it was.
    /// With no tab open it comes back empty, to pick what to open.
    pub fn toggle_collapsed(&mut self) {
        self.shown = !self.shown;
    }

    /// The tab that shows once the panel does.
    fn current(&self) -> Option<&PanelTab> {
        self.open.get(self.active?)
    }

    pub fn is_active(&self, tab: &PanelTab) -> bool {
        self.active() == Some(tab)
    }

    pub fn contains(&self, tab: &PanelTab) -> bool {
        self.open.contains(tab)
    }

    /// Shows `tab`, adding it after the last one unless it is open already,
    /// and says whether it was added. A tool the user hid stays out.
    pub fn open(&mut self, tab: PanelTab, layout: &ToolLayout) -> bool {
        if let Some(index) = self.position(&tab) {
            self.active = Some(index);
            self.shown = true;
            return false;
        }
        if tab.tool().is_some_and(|tool| layout.is_hidden(tool)) {
            return false;
        }
        self.open.push(tab);
        self.active = Some(self.open.len() - 1);
        self.shown = true;
        true
    }

    /// Adds `tab` after the last one unless it is open already, and leaves
    /// what shows as it is. The panel comes back on `tab` only when it had none.
    pub fn open_behind(&mut self, tab: PanelTab) {
        if self.position(&tab).is_none() {
            self.open.push(tab);
            self.active.get_or_insert(self.open.len() - 1);
        }
    }

    /// Shows `tab`, if it is open. Says whether it is.
    pub fn activate(&mut self, tab: &PanelTab) -> bool {
        let Some(index) = self.position(tab) else {
            return false;
        };
        self.active = Some(index);
        self.shown = true;
        true
    }

    /// Closes `tab`, if it is open, and says whether it was. When it was the
    /// one that showed, the tab that took its place shows, or the one before
    /// it when it was last.
    pub fn close(&mut self, tab: &PanelTab) -> bool {
        let Some(index) = self.position(tab) else {
            return false;
        };
        self.close_at(index);
        true
    }

    /// Puts `new` in the place of `old`, if `old` is open, showing where
    /// `old` showed, and says whether it was open. When `new` is open
    /// already, `old` closes and `new` keeps its place.
    pub fn replace(&mut self, old: &PanelTab, new: PanelTab) -> bool {
        let Some(index) = self.position(old) else {
            return false;
        };
        if self.position(&new).is_some() {
            self.close_at(index);
        } else {
            self.open[index] = new;
        }
        true
    }

    /// Closes every tab `close` picks, as one by one.
    pub fn close_where(&mut self, mut close: impl FnMut(&PanelTab) -> bool) {
        let mut index = 0;
        while index < self.open.len() {
            if close(&self.open[index]) {
                self.close_at(index);
            } else {
                index += 1;
            }
        }
    }

    /// Follows a change to the tools' layout: an open tool it hides closes.
    /// The other tabs stay where they are, and the one that showed still
    /// shows, if it is still open.
    pub fn arrange(&mut self, layout: &ToolLayout) {
        self.close_where(|tab| tab.tool().is_some_and(|tool| layout.is_hidden(tool)));
    }

    /// Makes the panel's terminal tabs those of `terminals`, as the thread
    /// on screen has them: one not listed closes, and one listed but not
    /// open joins at the end without being shown. A panel that showed one
    /// of the tabs a switch took away keeps showing while any tab is left.
    pub fn show_terminals(&mut self, terminals: &[String]) {
        let shown = self.shown;
        self.close_where(|tab| matches!(tab, PanelTab::Terminal(id) if !terminals.contains(id)));
        for id in terminals {
            let tab = PanelTab::Terminal(id.clone());
            if self.position(&tab).is_none() {
                self.open.push(tab);
                self.active.get_or_insert(self.open.len() - 1);
            }
        }
        self.shown = shown && !self.open.is_empty();
    }

    /// The tab whose conversation the one beside the thread on screen
    /// shows, of the tabs that show one ([`PanelTab::is_conversation`]),
    /// given `current`, the one it shows now. The tab that shows picks it.
    /// Behind another tab it stays on `current` while that one is open, so
    /// going back to it finds it as it was, and takes the first such tab
    /// otherwise.
    pub fn beside(&self, current: Option<&PanelTab>) -> Option<PanelTab> {
        if let Some(tab) = self.current().filter(|tab| tab.is_conversation()) {
            return Some(tab.clone());
        }
        let mut tabs = self.open.iter().filter(|tab| tab.is_conversation());
        if let Some(current) = current
            && tabs.clone().any(|tab| tab == current)
        {
            return Some(current.clone());
        }
        tabs.next().cloned()
    }

    fn position(&self, tab: &PanelTab) -> Option<usize> {
        self.open.iter().position(|open| open == tab)
    }

    fn close_at(&mut self, index: usize) {
        self.open.remove(index);
        if self.open.is_empty() {
            self.shown = false;
        }
        self.active = match self.active {
            _ if self.open.is_empty() => None,
            Some(active) if active > index => Some(active - 1),
            Some(active) => Some(active.min(self.open.len() - 1)),
            None => Some(0),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> PanelTab {
        PanelTab::File(path.into())
    }

    fn tool(tool: ToolTab) -> PanelTab {
        PanelTab::Tool(tool)
    }

    fn tabs(open: &[PanelTab]) -> Tabs {
        let mut tabs = Tabs::default();
        for tab in open {
            tabs.open(tab.clone(), &ToolLayout::default());
        }
        tabs
    }

    fn terminal(id: &str) -> PanelTab {
        PanelTab::Terminal(id.into())
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    fn thread(id: &str) -> tern_protocol::ids::ThreadId {
        tern_protocol::ids::ThreadId(id.into())
    }

    fn subagent(id: &str) -> PanelTab {
        PanelTab::Subagent(thread(id))
    }

    #[test]
    fn selecting_a_subagent_again_shows_its_open_tab() {
        let layout = ToolLayout::default();
        let mut tabs = tabs(&[subagent("one"), file("a.rs"), subagent("two")]);
        assert!(!tabs.open(subagent("one"), &layout));
        assert_eq!(
            tabs.tabs(),
            [subagent("one"), file("a.rs"), subagent("two")]
        );
        assert_eq!(tabs.active(), Some(&subagent("one")));
        // A side chat of the same thread is another tab.
        assert!(tabs.open(PanelTab::SideChat(thread("one")), &layout));
        assert_eq!(tabs.tabs().len(), 4);
    }

    #[test]
    fn a_started_subagent_takes_the_place_of_its_new_tab() {
        let mut tabs = tabs(&[file("a.rs"), PanelTab::NewSubagent, file("b.rs")]);
        tabs.activate(&PanelTab::NewSubagent);
        assert!(tabs.replace(&PanelTab::NewSubagent, subagent("one")));
        assert_eq!(tabs.tabs(), [file("a.rs"), subagent("one"), file("b.rs")]);
        assert!(tabs.is_active(&subagent("one")));
        // Once closed, nothing takes its place.
        assert!(!tabs.replace(&PanelTab::NewSubagent, subagent("two")));
        assert_eq!(tabs.tabs().len(), 3);
        // One open already keeps its place.
        tabs.open(PanelTab::NewSubagent, &ToolLayout::default());
        assert!(tabs.replace(&PanelTab::NewSubagent, subagent("one")));
        assert_eq!(tabs.tabs(), [file("a.rs"), subagent("one"), file("b.rs")]);
    }

    #[test]
    fn the_conversation_beside_shows_the_tab_that_shows() {
        let side = PanelTab::SideChat(thread("side"));
        let tabs = tabs(&[subagent("one"), side.clone(), file("a.rs")]);
        // Behind a file, it stays on the one it showed while its tab is open.
        assert_eq!(tabs.beside(Some(&side)), Some(side.clone()));
        assert_eq!(tabs.beside(Some(&subagent("one"))), Some(subagent("one")));
        // One whose tab closed gives way to the first tab of a conversation.
        assert_eq!(tabs.beside(Some(&subagent("gone"))), Some(subagent("one")));
        assert_eq!(tabs.beside(None), Some(subagent("one")));
        // The tab that shows picks it, a new subagent's too.
        let mut shown = tabs.clone();
        shown.activate(&subagent("one"));
        assert_eq!(shown.beside(Some(&side)), Some(subagent("one")));
        shown.open(PanelTab::NewSubagent, &ToolLayout::default());
        assert_eq!(shown.beside(Some(&side)), Some(PanelTab::NewSubagent));
        // Put away, it keeps the tab it comes back on.
        shown.toggle_collapsed();
        assert_eq!(shown.beside(Some(&side)), Some(PanelTab::NewSubagent));
        assert_eq!(Tabs::default().beside(Some(&subagent("one"))), None);
        assert_eq!(self::tabs(&[file("a.rs")]).beside(None), None);
    }

    #[test]
    fn a_thread_switch_swaps_the_terminal_tabs_and_keeps_the_rest() {
        let mut tabs = tabs(&[tool(ToolTab::Changes), terminal("term-1"), file("a.rs")]);
        tabs.activate(&terminal("term-1"));
        // The other thread has two terminals in the panel.
        tabs.show_terminals(&ids(&["term-2", "term-3"]));
        assert_eq!(
            tabs.tabs(),
            [
                tool(ToolTab::Changes),
                file("a.rs"),
                terminal("term-2"),
                terminal("term-3")
            ]
        );
        // The tab that took the closed one's place shows.
        assert_eq!(tabs.active(), Some(&file("a.rs")));
        // Its terminals stay as they are when nothing changed.
        tabs.activate(&terminal("term-3"));
        tabs.show_terminals(&ids(&["term-2", "term-3"]));
        assert_eq!(tabs.active(), Some(&terminal("term-3")));
    }

    #[test]
    fn terminal_tabs_join_a_put_away_panel_without_showing_it() {
        let mut tabs = Tabs::default();
        tabs.show_terminals(&ids(&["term-1"]));
        assert!(!tabs.is_shown());
        assert!(tabs.is_collapsed());
        tabs.toggle_collapsed();
        assert_eq!(tabs.active(), Some(&terminal("term-1")));
        // A thread with none empties and hides a panel of only terminals.
        tabs.show_terminals(&[]);
        assert!(tabs.is_empty());
        assert!(!tabs.is_shown());
    }

    #[test]
    fn a_shown_panel_of_terminals_keeps_showing_across_a_switch() {
        let mut tabs = tabs(&[terminal("term-1")]);
        tabs.show_terminals(&ids(&["term-4"]));
        assert!(tabs.is_shown());
        assert_eq!(tabs.active(), Some(&terminal("term-4")));
    }

    #[test]
    fn putting_the_panel_away_keeps_its_tabs() {
        let mut tabs = tabs(&[file("a.rs"), file("b.rs")]);
        tabs.toggle_collapsed();
        assert!(tabs.is_collapsed());
        assert_eq!(tabs.active(), None);
        assert!(!tabs.is_active(&file("b.rs")));
        assert_eq!(tabs.tabs(), [file("a.rs"), file("b.rs")]);
        tabs.toggle_collapsed();
        assert!(!tabs.is_collapsed());
        assert_eq!(tabs.active(), Some(&file("b.rs")));
    }

    #[test]
    fn showing_a_tab_brings_the_panel_back() {
        let mut tabs = tabs(&[file("a.rs"), file("b.rs")]);
        tabs.toggle_collapsed();
        assert!(tabs.open(file("c.rs"), &ToolLayout::default()));
        assert_eq!(tabs.active(), Some(&file("c.rs")));
        tabs.toggle_collapsed();
        assert!(!tabs.open(file("a.rs"), &ToolLayout::default()));
        assert_eq!(tabs.active(), Some(&file("a.rs")));
        tabs.toggle_collapsed();
        assert!(tabs.activate(&file("b.rs")));
        assert_eq!(tabs.active(), Some(&file("b.rs")));
    }

    #[test]
    fn a_panel_away_stays_away_through_other_changes() {
        let mut tabs = tabs(&[tool(ToolTab::Device), file("a.rs")]);
        tabs.toggle_collapsed();
        // A hidden tool opens nothing, so the panel stays away.
        let mut layout = ToolLayout::default();
        layout.hide(ToolTab::Changes);
        assert!(!tabs.open(tool(ToolTab::Changes), &layout));
        assert!(tabs.is_collapsed());
        tabs.close(&file("a.rs"));
        assert!(tabs.is_collapsed());
        tabs.arrange(&ToolLayout::default());
        assert!(tabs.is_collapsed());
        tabs.toggle_collapsed();
        assert_eq!(tabs.active(), Some(&tool(ToolTab::Device)));
    }

    #[test]
    fn an_empty_panel_shows_to_pick_what_to_open() {
        let mut tabs = Tabs::default();
        assert!(!tabs.is_shown());
        tabs.toggle_collapsed();
        assert!(tabs.is_shown());
        assert!(!tabs.is_collapsed());
        assert_eq!(tabs.active(), None);
        tabs.toggle_collapsed();
        assert!(!tabs.is_shown());
        tabs.toggle_collapsed();
        assert!(tabs.open(file("a.rs"), &ToolLayout::default()));
        assert_eq!(tabs.active(), Some(&file("a.rs")));
    }

    #[test]
    fn closing_the_last_tab_hides_the_panel() {
        let mut two = tabs(&[file("a.rs"), tool(ToolTab::Device)]);
        two.close(&file("a.rs"));
        assert!(two.is_shown());
        two.close(&tool(ToolTab::Device));
        assert!(!two.is_shown());
        // Hiding a tool the panel showed alone hides it too, with its items.
        let phone = PanelTab::Device {
            host: "local".into(),
            id: "phone".into(),
        };
        let mut alone = tabs(&[tool(ToolTab::Device), phone]);
        let mut layout = ToolLayout::default();
        layout.hide(ToolTab::Device);
        alone.arrange(&layout);
        assert!(alone.is_empty());
        assert!(!alone.is_shown());
    }

    #[test]
    fn opening_adds_a_tab_and_shows_it() {
        let mut tabs = Tabs::default();
        assert_eq!(tabs.active(), None);
        assert!(tabs.open(file("a.rs"), &ToolLayout::default()));
        assert!(tabs.open(file("b.rs"), &ToolLayout::default()));
        assert_eq!(tabs.tabs(), [file("a.rs"), file("b.rs")]);
        assert_eq!(tabs.active(), Some(&file("b.rs")));
    }

    #[test]
    fn opening_behind_leaves_what_shows() {
        let mut tabs = tabs(&[file("a.rs"), file("b.rs")]);
        tabs.activate(&file("a.rs"));
        tabs.open_behind(file("c.rs"));
        tabs.open_behind(file("b.rs"));
        assert_eq!(tabs.tabs(), [file("a.rs"), file("b.rs"), file("c.rs")]);
        assert_eq!(tabs.active(), Some(&file("a.rs")));
    }

    #[test]
    fn opening_an_open_item_shows_its_tab_in_place() {
        let mut tabs = tabs(&[file("a.rs"), file("b.rs"), file("c.rs")]);
        assert!(!tabs.open(file("a.rs"), &ToolLayout::default()));
        assert_eq!(tabs.tabs(), [file("a.rs"), file("b.rs"), file("c.rs")]);
        assert_eq!(tabs.active(), Some(&file("a.rs")));
    }

    #[test]
    fn a_new_tab_goes_after_the_open_ones_whatever_its_kind() {
        let layout = ToolLayout::default();
        let mut tabs = tabs(&[file("a.rs")]);
        // After an item, then after another tool.
        assert!(tabs.open(tool(ToolTab::PullRequest), &layout));
        assert!(tabs.open(tool(ToolTab::Explorer), &layout));
        assert!(tabs.open(file("b.rs"), &layout));
        let opened = [
            file("a.rs"),
            tool(ToolTab::PullRequest),
            tool(ToolTab::Explorer),
            file("b.rs"),
        ];
        assert_eq!(tabs.tabs(), opened);
        assert_eq!(tabs.active(), Some(&file("b.rs")));
        // One already open shows where it is.
        assert!(!tabs.open(tool(ToolTab::PullRequest), &layout));
        assert_eq!(tabs.tabs(), opened);
        assert_eq!(tabs.active(), Some(&tool(ToolTab::PullRequest)));
    }

    #[test]
    fn several_files_tabs_open_and_hiding_the_tool_closes_them() {
        let [one, two, three] = std::array::from_fn(|_| PanelTab::Files(Unique::fresh()));
        let mut tabs = tabs(&[one.clone(), file("a.rs"), two.clone()]);
        assert_eq!(tabs.tabs(), [one.clone(), file("a.rs"), two.clone()]);
        let mut layout = ToolLayout::default();
        layout.hide(ToolTab::Explorer);
        tabs.arrange(&layout);
        assert_eq!(tabs.tabs(), [file("a.rs")]);
        assert!(!tabs.open(three, &layout));
        assert_eq!(tabs.tabs(), [file("a.rs")]);
    }

    #[test]
    fn a_hidden_tool_does_not_open() {
        let mut layout = ToolLayout::default();
        layout.hide(ToolTab::Device);
        let mut tabs = tabs(&[file("a.rs")]);
        assert!(!tabs.open(tool(ToolTab::Device), &layout));
        assert_eq!(tabs.tabs(), [file("a.rs")]);
        assert_eq!(tabs.active(), Some(&file("a.rs")));
    }

    #[test]
    fn activating_shows_only_an_open_tab() {
        let mut tabs = tabs(&[file("a.rs"), file("b.rs")]);
        assert!(tabs.activate(&file("a.rs")));
        assert!(tabs.is_active(&file("a.rs")));
        assert!(!tabs.activate(&file("gone.rs")));
        assert!(tabs.is_active(&file("a.rs")));
    }

    #[test]
    fn closing_the_shown_tab_shows_the_one_after_it() {
        let mut tabs = tabs(&[file("a.rs"), file("b.rs"), file("c.rs")]);
        tabs.activate(&file("b.rs"));
        assert!(tabs.close(&file("b.rs")));
        assert_eq!(tabs.active(), Some(&file("c.rs")));
    }

    #[test]
    fn closing_the_last_shown_tab_shows_the_one_before_it() {
        let mut tabs = tabs(&[file("a.rs"), file("b.rs"), file("c.rs")]);
        tabs.close(&file("c.rs"));
        assert_eq!(tabs.active(), Some(&file("b.rs")));
    }

    #[test]
    fn closing_another_tab_keeps_the_shown_one() {
        let mut tabs = tabs(&[file("a.rs"), file("b.rs"), file("c.rs")]);
        tabs.close(&file("a.rs"));
        assert_eq!(tabs.active(), Some(&file("c.rs")));
        tabs.activate(&file("b.rs"));
        tabs.close(&file("c.rs"));
        assert_eq!(tabs.active(), Some(&file("b.rs")));
        assert!(!tabs.close(&file("gone.rs")));
        assert_eq!(tabs.tabs(), [file("b.rs")]);
    }

    #[test]
    fn closing_every_tab_leaves_none_to_show() {
        let mut tabs = tabs(&[file("a.rs")]);
        tabs.close(&file("a.rs"));
        assert!(tabs.is_empty());
        assert_eq!(tabs.active(), None);
        tabs.open(file("b.rs"), &ToolLayout::default());
        assert_eq!(tabs.active(), Some(&file("b.rs")));
    }

    #[test]
    fn closing_by_kind_follows_the_same_rule() {
        let mut tabs = tabs(&[
            tool(ToolTab::Device),
            file("a.rs"),
            tool(ToolTab::Explorer),
            file("b.rs"),
        ]);
        tabs.activate(&file("a.rs"));
        tabs.close_where(|tab| matches!(tab, PanelTab::File(_)));
        assert_eq!(
            tabs.tabs(),
            [tool(ToolTab::Device), tool(ToolTab::Explorer)]
        );
        assert_eq!(tabs.active(), Some(&tool(ToolTab::Explorer)));
        tabs.close_where(|_| true);
        assert!(tabs.is_empty());
        assert_eq!(tabs.active(), None);
    }

    #[test]
    fn arranging_closes_hidden_tools_and_moves_no_tab() {
        let mut tabs = tabs(&[
            tool(ToolTab::PullRequest),
            file("a.rs"),
            tool(ToolTab::Explorer),
            tool(ToolTab::Device),
        ]);
        let mut layout = ToolLayout::default();
        layout.hide(ToolTab::Explorer);
        tabs.arrange(&layout);
        assert_eq!(
            tabs.tabs(),
            [
                tool(ToolTab::PullRequest),
                file("a.rs"),
                tool(ToolTab::Device)
            ]
        );
        assert_eq!(tabs.active(), Some(&tool(ToolTab::Device)));
    }

    #[test]
    fn a_closed_tool_comes_back_after_the_open_tabs() {
        let layout = ToolLayout::default();
        let mut tabs = tabs(&[file("a.rs")]);
        assert!(tabs.open(tool(ToolTab::Docker), &layout));
        assert!(tabs.open(tool(ToolTab::Device), &layout));
        assert_eq!(
            tabs.tabs(),
            [file("a.rs"), tool(ToolTab::Docker), tool(ToolTab::Device)]
        );
        // Closing it shows the tab it sat beside.
        tabs.activate(&tool(ToolTab::Docker));
        assert!(tabs.close(&tool(ToolTab::Docker)));
        assert_eq!(tabs.active(), Some(&tool(ToolTab::Device)));
        // Opening it again puts it after the others.
        assert!(tabs.open(tool(ToolTab::Docker), &layout));
        assert_eq!(tabs.tabs().last(), Some(&tool(ToolTab::Docker)));
        assert_eq!(tabs.active(), Some(&tool(ToolTab::Docker)));
    }

    #[test]
    fn a_saved_layout_passes_over_names_it_does_not_know() {
        // "work-board" was the work board's, which tern no longer has.
        let layout = ToolLayout::from_keys(["pull-request", "nothing", "work-board", "device"]);
        assert_eq!(
            layout.hidden().collect::<Vec<_>>(),
            [ToolTab::PullRequest, ToolTab::Device]
        );
        assert_eq!(
            ToolLayout::from_keys(layout.hidden().map(ToolTab::key)),
            layout
        );
    }
}
