//! The tabs of the panel beside the conversation: what is open there, which
//! tab shows, and how the user arranged the panel's tools.
//!
//! A panel holds two kinds of tab, as Orca's right sidebar does. A tool is
//! one of a fixed set of views, kept in the order the user chose, and the
//! user can hide one. An item is something opened from the conversation,
//! such as a file, and comes and goes.

pub mod launcher;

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
    /// The device the thread has open.
    Device,
    /// The containers of the Docker engine on this Mac.
    Docker,
    /// Where the project's threads stand and its open GitHub issues, the
    /// sidebar's work board laid out wide.
    WorkBoard,
}

impl ToolTab {
    /// Every tool, in the order the panel starts with.
    pub const ALL: [ToolTab; 8] = [
        ToolTab::Explorer,
        ToolTab::Search,
        ToolTab::SourceControl,
        ToolTab::Changes,
        ToolTab::PullRequest,
        ToolTab::Device,
        ToolTab::Docker,
        ToolTab::WorkBoard,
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
            ToolTab::WorkBoard => "work-board",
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
    /// A file, by the path the server read it at.
    File(String),
    /// A window of another Mac app, mirrored and driven from the panel.
    MacApp,
    /// A browser tab, by the number the window gave it as it opened. The
    /// panel keeps as many as the user opens, as upstream's does.
    Preview(u64),
    /// A terminal of the thread on screen, by its id, as upstream's terminal
    /// surface. A thread's terminals leave the panel while another thread
    /// shows and come back with it ([`Tabs::show_terminals`]).
    Terminal(String),
    /// A side chat beside the thread on screen, by its thread.
    SideChat(tern_protocol::ids::ThreadId),
}

/// The order of the panel's tools and which of them the user hid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolLayout {
    /// Every tool once.
    order: [ToolTab; ToolTab::ALL.len()],
    /// Whether each tool is hidden, by its place in [`ToolTab::ALL`].
    hidden: [bool; ToolTab::ALL.len()],
}

impl Default for ToolLayout {
    fn default() -> Self {
        Self {
            order: ToolTab::ALL,
            hidden: [false; ToolTab::ALL.len()],
        }
    }
}

impl ToolLayout {
    /// The layout settings name: tools in `order` first, then any it leaves
    /// out in their first order, with those in `hidden` hidden. A name tern
    /// does not know, such as one a later version wrote, is passed over.
    pub fn from_keys<'a>(
        order: impl IntoIterator<Item = &'a str>,
        hidden: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut tools: Vec<ToolTab> = Vec::with_capacity(ToolTab::ALL.len());
        for tool in order.into_iter().filter_map(ToolTab::from_key) {
            if !tools.contains(&tool) {
                tools.push(tool);
            }
        }
        for tool in ToolTab::ALL {
            if !tools.contains(&tool) {
                tools.push(tool);
            }
        }
        let mut layout = Self::default();
        layout.order.copy_from_slice(&tools);
        for tool in hidden.into_iter().filter_map(ToolTab::from_key) {
            layout.hide(tool);
        }
        layout
    }

    /// Every tool, in the user's order, hidden ones too.
    pub fn order(&self) -> &[ToolTab] {
        &self.order
    }

    /// The tools the user hid, in the user's order.
    pub fn hidden(&self) -> impl Iterator<Item = ToolTab> + '_ {
        self.order
            .iter()
            .copied()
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

    /// Moves `tool` one place to the left, if it is not first.
    pub fn move_left(&mut self, tool: ToolTab) {
        let place = self.place(tool);
        if place > 0 {
            self.order.swap(place, place - 1);
        }
    }

    /// Moves `tool` one place to the right, if it is not last.
    pub fn move_right(&mut self, tool: ToolTab) {
        let place = self.place(tool);
        if place + 1 < self.order.len() {
            self.order.swap(place, place + 1);
        }
    }

    /// Puts the tools back in their first order, every one shown.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Where `tool` is in the user's order.
    fn place(&self, tool: ToolTab) -> usize {
        self.order
            .iter()
            .position(|other| *other == tool)
            .unwrap_or_default()
    }
}

/// Where `tool` is in [`ToolTab::ALL`].
fn slot(tool: ToolTab) -> usize {
    ToolTab::ALL
        .iter()
        .position(|other| *other == tool)
        .unwrap_or_default()
}

/// The open tabs, the one that shows, and whether the panel shows. Tools
/// come first, in the layout's order, then items in the order they opened.
/// Showing a tab shows the panel, and closing the last one hides it, as
/// upstream's right panel does. The user can show the panel with no tab,
/// to pick what to open, or put it away with its tabs kept.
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

    /// Shows `tab`, adding it unless it is open already, and says whether it
    /// was added. A tool takes its place in `layout`'s order, and a tool the
    /// user hid stays out.
    pub fn open(&mut self, tab: PanelTab, layout: &ToolLayout) -> bool {
        if let Some(index) = self.position(&tab) {
            self.active = Some(index);
            self.shown = true;
            return false;
        }
        let index = match &tab {
            PanelTab::Tool(tool) if layout.is_hidden(*tool) => return false,
            PanelTab::Tool(tool) => {
                let place = layout.place(*tool);
                self.open
                    .iter()
                    .position(|open| match open {
                        PanelTab::Tool(other) => layout.place(*other) > place,
                        _ => true,
                    })
                    .unwrap_or(self.open.len())
            }
            _ => self.open.len(),
        };
        self.open.insert(index, tab);
        self.active = Some(index);
        self.shown = true;
        true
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

    /// Follows a change to the tools' layout: the open tools take its order,
    /// and one it hides closes. The tab that showed still shows, if it is
    /// still open.
    pub fn arrange(&mut self, layout: &ToolLayout) {
        self.close_where(|tab| matches!(tab, PanelTab::Tool(tool) if layout.is_hidden(*tool)));
        let current = self.current().cloned();
        let shown = self.shown;
        let tools = self
            .open
            .iter()
            .take_while(|tab| matches!(tab, PanelTab::Tool(_)))
            .count();
        self.open[..tools].sort_by_key(|tab| match tab {
            PanelTab::Tool(tool) => layout.place(*tool),
            _ => usize::MAX,
        });
        if let Some(current) = current {
            self.activate(&current);
        }
        self.shown = shown;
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
        // Hiding a tool the panel showed alone hides it too.
        let mut alone = tabs(&[tool(ToolTab::Device)]);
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
    fn opening_an_open_item_shows_its_tab_in_place() {
        let mut tabs = tabs(&[file("a.rs"), file("b.rs"), file("c.rs")]);
        assert!(!tabs.open(file("a.rs"), &ToolLayout::default()));
        assert_eq!(tabs.tabs(), [file("a.rs"), file("b.rs"), file("c.rs")]);
        assert_eq!(tabs.active(), Some(&file("a.rs")));
    }

    #[test]
    fn tools_come_before_items_in_the_layouts_order() {
        let mut layout = ToolLayout::default();
        layout.move_left(ToolTab::Device);
        let mut tabs = tabs(&[file("a.rs")]);
        tabs.open(tool(ToolTab::PullRequest), &layout);
        tabs.open(tool(ToolTab::Explorer), &layout);
        tabs.open(tool(ToolTab::Device), &layout);
        assert_eq!(
            tabs.tabs(),
            [
                tool(ToolTab::Explorer),
                tool(ToolTab::Device),
                tool(ToolTab::PullRequest),
                file("a.rs"),
            ]
        );
        assert_eq!(tabs.active(), Some(&tool(ToolTab::Device)));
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
            [tool(ToolTab::Explorer), tool(ToolTab::Device)]
        );
        assert_eq!(tabs.active(), Some(&tool(ToolTab::Device)));
        tabs.close_where(|_| true);
        assert!(tabs.is_empty());
        assert_eq!(tabs.active(), None);
    }

    #[test]
    fn arranging_follows_a_new_layout() {
        let mut tabs = tabs(&[
            tool(ToolTab::Explorer),
            tool(ToolTab::PullRequest),
            tool(ToolTab::Device),
            file("a.rs"),
        ]);
        tabs.activate(&tool(ToolTab::Device));
        let mut layout = ToolLayout::default();
        layout.move_left(ToolTab::Device);
        layout.move_left(ToolTab::Device);
        layout.hide(ToolTab::Explorer);
        tabs.arrange(&layout);
        assert_eq!(
            tabs.tabs(),
            [
                tool(ToolTab::Device),
                tool(ToolTab::PullRequest),
                file("a.rs")
            ]
        );
        assert_eq!(tabs.active(), Some(&tool(ToolTab::Device)));
    }

    #[test]
    fn tools_move_within_the_row() {
        let mut layout = ToolLayout::default();
        layout.move_left(ToolTab::Explorer);
        assert_eq!(layout.order(), ToolTab::ALL);
        layout.move_right(ToolTab::WorkBoard);
        assert_eq!(layout.order(), ToolTab::ALL);
        layout.move_right(ToolTab::Explorer);
        assert_eq!(
            layout.order(),
            [
                ToolTab::Search,
                ToolTab::Explorer,
                ToolTab::SourceControl,
                ToolTab::Changes,
                ToolTab::PullRequest,
                ToolTab::Device,
                ToolTab::Docker,
                ToolTab::WorkBoard
            ]
        );
        layout.hide(ToolTab::Device);
        layout.reset();
        assert_eq!(layout, ToolLayout::default());
    }

    #[test]
    fn a_layout_saved_before_the_work_board_puts_it_last() {
        let layout = ToolLayout::from_keys(
            [
                "explorer",
                "search",
                "source-control",
                "changes",
                "pull-request",
                "device",
                "docker",
            ],
            [],
        );
        assert_eq!(layout.order().last(), Some(&ToolTab::WorkBoard));
        assert!(!layout.is_hidden(ToolTab::WorkBoard));
        let mut tabs = tabs(&[file("a.rs")]);
        assert!(tabs.open(tool(ToolTab::WorkBoard), &layout));
        assert!(tabs.open(tool(ToolTab::Device), &layout));
        assert_eq!(
            tabs.tabs(),
            [
                tool(ToolTab::Device),
                tool(ToolTab::WorkBoard),
                file("a.rs")
            ]
        );
        // Popping the board out closes its tab, and the tab it sat beside
        // shows.
        tabs.activate(&tool(ToolTab::WorkBoard));
        assert!(tabs.close(&tool(ToolTab::WorkBoard)));
        assert_eq!(tabs.active(), Some(&file("a.rs")));
        // Docking it back opens it in its place.
        assert!(tabs.open(tool(ToolTab::WorkBoard), &layout));
        assert_eq!(tabs.tabs()[1], tool(ToolTab::WorkBoard));
        assert_eq!(tabs.active(), Some(&tool(ToolTab::WorkBoard)));
    }

    #[test]
    fn a_saved_layout_keeps_every_tool_once() {
        let layout = ToolLayout::from_keys(
            ["device", "terminal", "device", "explorer"],
            ["pull-request", "nothing"],
        );
        assert_eq!(
            layout.order(),
            [
                ToolTab::Device,
                ToolTab::Explorer,
                ToolTab::Search,
                ToolTab::SourceControl,
                ToolTab::Changes,
                ToolTab::PullRequest,
                ToolTab::Docker,
                ToolTab::WorkBoard
            ]
        );
        assert_eq!(layout.hidden().collect::<Vec<_>>(), [ToolTab::PullRequest]);
        let keys: Vec<&str> = layout.order().iter().map(|tool| tool.key()).collect();
        let hidden: Vec<&str> = layout.hidden().map(ToolTab::key).collect();
        assert_eq!(ToolLayout::from_keys(keys, hidden), layout);
    }
}
