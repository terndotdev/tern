//! Whose panel shows, which tabs it has, and how long it stays.

use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelMode, PanelTab, ToolLayout, ToolTab};
use tern_protocol::ids::ThreadId;

use super::super::super::{
    PanelCame, PanelChange, PanelPrefs, Slot, TabChange, TerminalAct, TerminalChange,
};
use super::*;

const CHANGES: PanelTab = PanelTab::Tool(ToolTab::Changes);

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn select(thread: &str) -> Input {
    Input::Select(Some(id(thread)))
}

/// The rows of the project with `threads`.
fn listing(threads: &[&str]) -> Value {
    let mut rows = rows("idle");
    let row = rows["snapshot"]["threads"][0].clone();
    let threads = threads.iter().map(|id| {
        let mut row = row.clone();
        row["id"] = json!(id);
        row
    });
    rows["snapshot"]["threads"] = threads.collect();
    rows
}

/// A window that opened as `prefs` say, on no thread of a server whose list is whole.
fn window_with(panel: PanelPrefs) -> (Window, ServerId) {
    let mut window = Window::new();
    let launch = Launch {
        panel,
        ..Launch::plain()
    };
    window.state = State::new(launch, window.now);
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.shell(server, listing(&["a", "b"]));
    window.shell(server, json!({ "kind": "synchronized" }));
    (window, server)
}

fn window() -> (Window, ServerId) {
    window_with(PanelPrefs {
        hidden: ToolLayout::default(),
        mode: PanelMode::Collapsed,
    })
}

impl Window {
    fn slot(&self) -> Slot {
        self.state.panel().slot()
    }

    /// The panels whose views stay.
    fn kept(&self) -> Vec<Slot> {
        let panels = self.state.open().panels.into_iter();
        panels.map(|panel| panel.slot).collect()
    }

    fn tabs(&self) -> Vec<PanelTab> {
        self.state.panel().tabs().tabs().to_vec()
    }

    fn change_tabs(&mut self, slot: Slot, change: TabChange) {
        self.take(Input::Panel(PanelChange::In(slot, change)));
    }

    fn open_tab_of(&mut self, tab: PanelTab) {
        self.change_tabs(self.slot(), TabChange::Open(tab));
    }

    /// Has `input` go elsewhere, and gives the panel that came on screen if another did.
    fn panel_for(&mut self, input: Input) -> Option<PanelCame> {
        let effects = self.take(input).effects.into_iter();
        let mut came = effects.filter_map(|effect| {
            let Effect::PanelCame(came) = effect else {
                return None;
            };
            Some(came)
        });
        came.next()
    }

    fn starts(&mut self, thread: &str) {
        self.take(Input::Panel(PanelChange::Starts {
            project: ProjectId("project".into()),
            thread: id(thread),
        }));
    }
}

fn file(path: &str) -> PanelTab {
    PanelTab::File(path.into())
}

#[test]
fn a_new_threads_panel_keeps_its_slot_as_it_becomes_a_thread() {
    // Also one that nothing was opened in, where the window goes there at once.
    for opened in [true, false] {
        let (mut window, server) = window();
        window.take(new_thread("project"));
        let slot = window.slot();
        if opened {
            window.open_tab_of(CHANGES);
        }
        window.starts("c");
        window.shell(server, listing(&["a", "b", "c"]));
        if opened {
            // The user looks elsewhere first.
            window.take(select("a"));
            assert_ne!(window.slot(), slot);
        }
        let effects = window.take(select("c")).effects;
        assert!(
            matches!(&effects[0], Effect::PanelTaken { project, thread }
                if project.as_str() == "project" && *thread == id("c")),
            "{effects:?}"
        );
        assert_eq!(window.slot(), slot);
        assert_eq!(!window.tabs().is_empty(), opened);

        // The next new thread of the project has another.
        window.take(new_thread("project"));
        assert_ne!(window.slot(), slot);
        assert!(window.tabs().is_empty());
    }
}

#[test]
fn each_panel_comes_back_with_the_room_it_had() {
    let (mut window, _) = window();
    window.take(select("a"));
    window.open_tab_of(CHANGES);
    let a = window.slot();
    let hidden = ToolLayout::default();
    let mode = PanelMode::Maximized;
    window.take(Input::Panel(PanelChange::Prefs(PanelPrefs {
        hidden,
        mode,
    })));
    let collapsed = PanelCame {
        left: a,
        mode: PanelMode::Collapsed,
    };
    assert_eq!(window.panel_for(select("b")), Some(collapsed));
    window.open_tab_of(CHANGES);
    let b = window.slot();
    let maximized = PanelCame {
        left: b,
        mode: PanelMode::Maximized,
    };
    assert_eq!(window.panel_for(select("a")), Some(maximized));
    assert_eq!(window.panel_for(select("a")), None);
    // One that opened since the preferences last said how much room it has.
    let expanded = PanelCame {
        left: a,
        mode: PanelMode::Expanded,
    };
    assert_eq!(window.panel_for(select("b")), Some(expanded));
}

#[test]
fn the_panel_open_at_the_last_quit_opens_on_the_first_thread_alone() {
    let prefs = PanelPrefs {
        hidden: ToolLayout::default(),
        mode: PanelMode::Maximized,
    };
    let (mut window, _) = window_with(prefs);
    let shown = |window: &Window| window.state.panel().tabs().is_shown();
    assert!(shown(&window));
    // It stays so while the window only goes from server to server.
    window.take(Input::ServerLeft);
    assert!(shown(&window));
    window.take(Input::ServerShown(key(HOME)));
    let came = window.panel_for(select("a")).unwrap();
    assert_eq!(came.mode, PanelMode::Maximized);
    assert!(shown(&window));
    for elsewhere in [select("b"), Input::Select(None)] {
        assert_eq!(
            window.panel_for(elsewhere).unwrap().mode,
            PanelMode::Collapsed
        );
        assert!(!shown(&window));
    }
    window.take(Input::ServerLeft);
    assert!(!shown(&window));
}

#[test]
fn a_panel_goes_with_its_thread_once_the_list_is_whole() {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.shell(server, listing(&["a", "b"]));
    window.take(select("a"));
    window.open_tab_of(CHANGES);
    // A subagent that the list leaves out, opened from `a`.
    window.take(Input::SelectUnlisted {
        thread: id("child"),
        title: "Child".into(),
        parent: Some(id("a")),
    });
    window.open_tab_of(CHANGES);
    window.take(select("b"));
    let count = |window: &Window| window.state.panels().count();
    let left = |window: &mut Window| {
        window.take(Input::Panel(PanelChange::RowsLeft));
        window.state.panels().count()
    };
    window.shell(server, listing(&["b"]));
    assert_eq!(left(&mut window), 3);
    window.shell(server, listing(&["a", "b"]));
    window.shell(server, json!({ "kind": "synchronized" }));
    assert_eq!(left(&mut window), 3);
    let views = window.kept();
    window.shell(server, listing(&["b"]));
    assert_eq!(count(&window), 3);
    assert_eq!(left(&mut window), 1);
    // What their tabs show goes with them.
    assert_eq!(window.kept(), views[..1]);
}

#[test]
fn what_comes_to_a_thread_off_screen_waits_in_its_panel() {
    let (mut window, _) = window();
    window.take(select("a"));
    let b = Owner::Thread(id("b"));
    assert!(window.state.can_have_panel(&b));
    window.take(Input::Panel(PanelChange::Wanted(b.clone())));
    let slot = window.state.panel_of(&b).unwrap().slot();
    assert!(window.kept().contains(&slot));
    window.change_tabs(slot, TabChange::Open(file("late.rs")));
    assert!(window.tabs().is_empty());
    assert_eq!(*window.state.panel_owner(), Owner::Thread(id("a")));
    window.take(select("b"));
    assert_eq!(window.slot(), slot);
    assert_eq!(window.tabs(), [file("late.rs")]);

    // A thread that is gone can have none, but for the one on screen.
    let gone = Owner::Thread(id("gone"));
    assert!(!window.state.can_have_panel(&gone));
    window.take(Input::SelectUnlisted {
        thread: id("gone"),
        title: "Gone".into(),
        parent: None,
    });
    assert!(window.state.can_have_panel(&gone));
}

#[test]
fn a_change_of_a_panel_that_is_gone_touches_no_other() {
    let (mut window, _) = window();
    window.take(select("a"));
    window.open_tab_of(CHANGES);
    let slot = window.slot();
    window.take(Input::ServerLeft);
    assert!(window.state.panel_at(slot).is_none());
    window.change_tabs(slot, TabChange::Open(file("late.rs")));
    assert!(window.tabs().is_empty());
}

#[test]
fn a_tool_that_the_user_hid_opens_no_tab() {
    let (mut window, _) = window();
    window.take(select("a"));
    let hidden = ToolLayout::from_keys(["changes"]);
    let mode = PanelMode::Collapsed;
    window.take(Input::Panel(PanelChange::Prefs(PanelPrefs {
        hidden,
        mode,
    })));
    window.open_tab_of(CHANGES);
    assert!(window.tabs().is_empty());
    window.open_tab_of(file("one.rs"));
    assert_eq!(window.tabs(), [file("one.rs")]);
}

#[test]
fn a_thread_has_the_tab_of_one_side_chat() {
    let (mut window, _) = window();
    window.take(select("a"));
    window.open_tab_of(file("one.rs"));
    let side = |chat: &str| PanelTab::SideChat(id(chat));
    let show = |window: &mut Window, chat: Option<&str>| {
        window.change_tabs(window.slot(), TabChange::SideChat(chat.map(id)));
    };
    show(&mut window, Some("one"));
    assert_eq!(window.tabs(), [file("one.rs"), side("one")]);
    // It stays behind another tab.
    let front = TabChange::Activate(file("one.rs"));
    window.change_tabs(window.slot(), front);
    show(&mut window, Some("one"));
    assert!(window.state.panel().tabs().is_active(&file("one.rs")));
    show(&mut window, Some("two"));
    assert_eq!(window.tabs(), [file("one.rs"), side("two")]);
    assert!(window.state.panel().tabs().is_active(&side("two")));
    show(&mut window, None);
    assert_eq!(window.tabs(), [file("one.rs")]);
}

#[test]
fn the_panel_has_a_tab_for_each_terminal_that_its_thread_has_there() {
    let (mut window, _) = window();
    window.take(select("a"));
    let act = |thread: &str, act| {
        let thread = id(thread);
        Input::Terminals(TerminalChange::Act { thread, act })
    };
    let to_panel = |terminal: Option<&str>| TerminalAct::ToPanel {
        terminal: terminal.map(str::to_owned),
        fresh: terminal.is_none(),
    };
    window.take(act("a", to_panel(None)));
    let [PanelTab::Terminal(terminal)] = &window.tabs()[..] else {
        panic!("{:?}", window.tabs());
    };
    let terminal = terminal.clone();
    let tab = || PanelTab::Terminal(terminal.clone());
    // It does not come to the front by itself, and has no view until it does.
    let views = |window: &Window| window.state.open().terminals.len();
    assert!(!window.state.panel_terminal_lags());
    window.open_tab_of(tab());
    assert!(window.state.panel_terminal_lags());
    // Nor does one that the window passes through.
    window.take(select("b"));
    assert!(!window.state.panel_terminal_lags());
    window.take(Input::UpdateEnded);
    assert_eq!((window.tabs(), views(&window)), (Vec::new(), 0));
    window.take(select("a"));
    assert_eq!(window.tabs(), [tab()]);
    window.take(Input::UpdateEnded);
    assert_eq!(views(&window), 1);
    assert!(!window.state.panel_terminal_lags());

    // Off screen it goes to the drawer, and its tab is gone as the thread is back.
    window.take(select("b"));
    window.take(act("a", TerminalAct::ToDrawer(terminal.clone())));
    window.take(select("a"));
    assert!(window.tabs().is_empty());

    // One that the user is brought to has its view at once, for the keys.
    window.take(act("a", to_panel(None)));
    let another = window.tabs()[0].clone();
    window.change_tabs(window.slot(), TabChange::Activate(another));
    assert_eq!(views(&window), 2);
}

#[test]
fn a_panel_open_to_pick_from_stays_open_as_terminals_come_and_go() {
    let (mut window, _) = window();
    window.take(select("a"));
    window.change_tabs(window.slot(), TabChange::Toggle);
    let act = |thread: &str| {
        let act = TerminalAct::ToPanel {
            terminal: None,
            fresh: true,
        };
        let thread = id(thread);
        Input::Terminals(TerminalChange::Act { thread, act })
    };
    window.take(act("b"));
    assert!(window.state.panel().tabs().is_shown());
    assert!(window.tabs().is_empty());
}
