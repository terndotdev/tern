//! Which terminals have a view, and what the drawer does as they come and go.

use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::{MetadataEvent, SessionStatus, TerminalSummary};

use super::super::super::{Ask, Refocus, TerminalAct, TerminalAsk, TerminalChange, TerminalId};
use super::*;

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// A window on the thread `a` of a server that has a thread `b` too, whose last
/// quit left the drawer open if `drawer_was_open`.
fn window(drawer_was_open: bool) -> (Window, ServerId) {
    let mut window = Window::new();
    let launch = Launch {
        drawer_was_open,
        ..Launch::plain()
    };
    window.state = State::new(launch, window.now);
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.shell(server, two_threads(None));
    window.take(Input::Select(Some(id("a"))));
    (window, server)
}

/// The threads `a`, which works in `worktree` if there is one, and `b`.
fn two_threads(worktree: Option<&str>) -> Value {
    let mut rows = rows("idle");
    let threads = rows["snapshot"]["threads"].as_array_mut().unwrap();
    let mut other = threads[0].clone();
    other["id"] = json!("b");
    threads[0]["worktreePath"] = json!(worktree);
    threads.push(other);
    rows
}

fn listed(terminals: &[(&str, &str)]) -> MetadataEvent {
    let running = |(thread, terminal): &(&str, &str)| TerminalSummary {
        thread_id: id(thread),
        terminal_id: (*terminal).into(),
        status: SessionStatus::Running,
        has_running_subprocess: false,
        label: String::new(),
    };
    MetadataEvent::Snapshot {
        terminals: terminals.iter().map(running).collect(),
    }
}

fn removed(thread: &str, terminal: &str) -> MetadataEvent {
    MetadataEvent::Remove {
        thread_id: id(thread),
        terminal_id: terminal.into(),
    }
}

impl Window {
    fn terminals(&mut self, change: TerminalChange) -> Out {
        self.take(Input::Terminals(change))
    }

    fn use_terminals(&mut self, thread: &str, act: TerminalAct) -> Out {
        let thread = id(thread);
        self.terminals(TerminalChange::Act { thread, act })
    }

    /// Has this terminal in front in the drawer of the thread on screen.
    fn shows(&mut self, terminal: &str) {
        let thread = self.state.selected().unwrap().0.clone();
        self.use_terminals(&thread, TerminalAct::Select(terminal.into()));
    }

    fn hear(&mut self, server: ServerId, event: MetadataEvent) -> Out {
        self.terminals(TerminalChange::Listed { server, event })
    }

    fn close(&mut self, server: ServerId, thread: &str, terminal: &str) -> Out {
        self.terminals(TerminalChange::Ended {
            server,
            thread: id(thread),
            terminal: terminal.into(),
        })
    }

    /// The terminal by this name, if it has a view.
    fn view(&self, origin: &str, thread: &str, terminal: &str) -> Option<TerminalId> {
        let key = (id(thread), terminal.to_owned());
        let shown = self.server(origin).shown_terminal(&key)?;
        assert!(self.state.open().terminals.contains(&shown));
        Some(shown)
    }

    fn views(&self) -> usize {
        self.state.open().terminals.len()
    }

    fn drawer_is_open(&self) -> bool {
        let thread = self.state.selected().unwrap();
        self.server(HOME).terminals().is_open(thread)
    }
}

/// The terminals the server is asked to end.
fn closes(out: &Out) -> Vec<(ServerId, &str, &str)> {
    let closes = out.requests.iter().map(|request| match request {
        Request::CloseTerminal {
            server,
            thread,
            terminal,
        } => (*server, thread.as_str(), terminal.as_str()),
        Request::Dispatch { .. }
        | Request::MakeNoProject { .. }
        | Request::ChangeProject { .. }
        | Request::CheckProvider { .. }
        | Request::CheckProviders { .. }
        | Request::FollowSetup { .. }
        | Request::FollowConversation { .. }
        | Request::FollowBeside { .. }
        | Request::Limits { .. }
        | Request::Accounts(_)
        | Request::ClaudeSetup { .. }
        | Request::Watch { .. }
        | Request::Stash(_)
        | Request::WriteFile(_)
        | Request::Answer { .. }
        | Request::Send { .. }
        | Request::TellBrowsers { .. }
        | Request::CloseDevice { .. }
        | Request::ReadFile { .. }
        | Request::SearchFiles { .. }
        | Request::StopSearch { .. }
        | Request::ReadArchive { .. }
        | Request::Workflows { .. }
        | Request::SearchMessages { .. }
        | Request::LoadAttachment { .. }
        | Request::Git { .. } => panic!("only terminals close"),
    });
    closes.collect()
}

fn closes_drawer(out: &Out) -> bool {
    match out.effects[..] {
        [] => false,
        [Effect::DrawerClosed] => true,
        ref others => panic!("{others:?}"),
    }
}

#[test]
fn a_terminal_has_a_view_once_it_showed_and_until_it_ends() {
    let (mut window, server) = window(false);
    window.hear(server, listed(&[("a", "term-1"), ("a", "term-2")]));
    assert_eq!(window.views(), 0);
    window.use_terminals("a", TerminalAct::Toggle);
    // Only the one in front showed. One the thread does not have gets none.
    window.shows("term-9");
    let shown = window.view(HOME, "a", "term-1").unwrap();
    assert_eq!(window.views(), 1);

    // It stays wherever the terminal and the window go.
    window.use_terminals(
        "a",
        TerminalAct::ToPanel {
            terminal: Some("term-1".into()),
            fresh: false,
        },
    );
    window.use_terminals("a", TerminalAct::ToDrawer("term-1".into()));
    window.use_terminals("a", TerminalAct::Toggle);
    window.shows("term-1");
    window.link(server, Link::Disconnected("lost".into()));
    window.link(server, Link::Connected);
    window.hear(server, listed(&[]));
    window.take(Input::Select(Some(id("b"))));
    window.follow(AWAY, "token");
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    assert_eq!(window.view(HOME, "a", "term-1"), Some(shown));

    let out = window.close(server, "a", "term-1");
    assert_eq!(closes(&out), [(server, "a", "term-1")]);
    assert_eq!(window.view(HOME, "a", "term-1"), None);
    // The other one was in front in the drawer while this was in the panel.
    assert!(window.view(HOME, "a", "term-2").is_some());
}

#[test]
fn a_terminal_that_ended_elsewhere_is_not_followed_again() {
    let (mut window, server) = window(false);
    window.hear(
        server,
        listed(&[("a", "term-1"), ("a", "term-2"), ("a", "term-3")]),
    );
    window.use_terminals("a", TerminalAct::Toggle);
    window.shows("term-1");
    window.shows("term-2");
    let before = window.view(HOME, "a", "term-1");
    let out = window.hear(server, removed("a", "term-1"));
    assert_eq!(closes(&out), [(server, "a", "term-1")]);
    assert_eq!(window.view(HOME, "a", "term-1"), None);
    assert!(window.view(HOME, "a", "term-2").is_some());
    // One that never showed was not followed.
    assert_eq!(closes(&window.hear(server, removed("a", "term-3"))), []);

    // Another takes the name, with a view of its own.
    window.use_terminals("a", TerminalAct::New);
    window.shows("term-1");
    let after = window.view(HOME, "a", "term-1");
    assert!(after.is_some() && after != before);
}

#[test]
fn terminals_go_with_the_following_of_their_server() {
    let (mut window, server) = window(false);
    window.use_terminals("a", TerminalAct::Toggle);
    window.shows("term-1");
    // Paired again.
    let again = window.follow(HOME, "token");
    assert_eq!(window.views(), 0);
    window.hear(server, listed(&[("a", "term-1")]));
    assert!(window.server(HOME).terminals().tabs(&id("a")).is_empty());
    window.hear(again, listed(&[("a", "term-1")]));
    assert_eq!(window.server(HOME).terminals().tabs(&id("a")).len(), 1);
    window.take(Input::ServerDropped(key(HOME)));
    assert_eq!(window.views(), 0);
}

#[test]
fn a_shell_starts_where_the_thread_worked_as_its_terminal_first_showed() {
    let (mut window, server) = window(false);
    window.use_terminals("a", TerminalAct::New);
    window.shows("term-1");
    window.shell(server, two_threads(Some("/worktree")));
    window.shows("term-1");
    window.use_terminals("a", TerminalAct::New);
    window.shows("term-2");
    window.shell(server, two_threads(None));
    for (terminal, folder, worktree) in [
        ("term-1", SCRATCH, None),
        ("term-2", "/worktree", Some("/worktree")),
    ] {
        let view = window.view(HOME, "a", terminal).unwrap();
        let shown = window.state.terminal(view).unwrap();
        assert!(shown.server == server);
        assert_eq!(shown.key, &(id("a"), terminal.to_owned()));
        assert_eq!((shown.folder, shown.worktree), (folder, worktree));
    }
}

#[test]
fn a_shell_starts_where_its_project_is_once_that_has_another_folder() {
    let (mut window, server) = window(false);
    // One starts in the project, and one in a worktree of the same thread.
    window.use_terminals("a", TerminalAct::New);
    window.shows("term-1");
    window.shell(server, two_threads(Some("/worktree")));
    window.use_terminals("a", TerminalAct::New);
    window.shows("term-2");
    // Another server has a project in the same folder.
    let away = window.follow(AWAY, "token");
    window.shell(away, two_threads(None));
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    window.take(Input::Select(Some(id("a"))));
    window.use_terminals("a", TerminalAct::New);
    window.shows("term-1");

    let folder = |window: &Window, origin: &str, terminal: &str| {
        let view = window.view(origin, "a", terminal).unwrap();
        window.state.terminal(view).unwrap().folder.to_owned()
    };
    let views = window.views();
    window.shell(server, project(2, "other", "/other"));
    assert_eq!(folder(&window, HOME, "term-1"), SCRATCH);
    window.shell(server, project(3, "project", "/moved"));
    assert_eq!(folder(&window, HOME, "term-1"), "/moved");
    assert_eq!(folder(&window, HOME, "term-2"), "/worktree");
    assert_eq!(folder(&window, AWAY, "term-1"), SCRATCH);
    // Each keeps its view, and so its shell.
    assert_eq!(window.views(), views);
}

#[test]
fn the_next_launch_leaves_the_drawer_closed_once_the_user_closed_it() {
    let (mut window, server) = window(false);
    let panel = |terminal: &str| TerminalAct::ToPanel {
        terminal: Some(terminal.into()),
        fresh: false,
    };
    assert!(!closes_drawer(
        &window.use_terminals("a", TerminalAct::Toggle)
    ));
    assert!(closes_drawer(
        &window.use_terminals("a", TerminalAct::Toggle)
    ));
    window.use_terminals("a", TerminalAct::New);
    assert!(!closes_drawer(&window.use_terminals("a", panel("term-1"))));
    assert!(closes_drawer(&window.use_terminals("a", panel("term-2"))));
    // One of the panel has no drawer to close.
    assert!(!closes_drawer(&window.close(server, "a", "term-2")));
    window.use_terminals("a", TerminalAct::ToDrawer("term-1".into()));
    assert!(closes_drawer(&window.close(server, "a", "term-1")));

    // What ended elsewhere was not the user's doing.
    window.use_terminals("a", TerminalAct::New);
    assert!(!closes_drawer(&window.hear(server, removed("a", "term-1"))));
    assert!(!window.drawer_is_open());

    // Nor does one off screen say how the user has it.
    window.use_terminals("a", TerminalAct::New);
    window.take(Input::Select(Some(id("b"))));
    assert!(!closes_drawer(&window.use_terminals("a", panel("term-1"))));
    window.use_terminals("b", TerminalAct::New);
    window.use_terminals("a", TerminalAct::ToDrawer("term-1".into()));
    assert!(!closes_drawer(&window.close(server, "a", "term-1")));
    let away = window.follow(AWAY, "token");
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    assert!(!closes_drawer(&window.close(server, "b", "term-1")));
    assert!(!closes_drawer(&window.close(away, "b", "term-1")));
}

#[test]
fn the_drawer_opens_once_on_launch() {
    let (mut window, server) = window(true);
    window.hear(server, listed(&[("b", "term-1")]));
    window.update_ended();
    assert!(!window.drawer_is_open());
    // Not before the thread shows: a page covers it, and the window can go on to another one
    // in the same update.
    window.take(another_page());
    window.hear(server, listed(&[("a", "term-1")]));
    window.update_ended();
    assert!(!window.state.drawer_lags() && !window.drawer_is_open());
    window.take(Input::Pages(PageChange::Leave));
    assert!(window.state.drawer_lags() && !window.drawer_is_open());
    window.update_ended();
    assert!(!window.state.drawer_lags() && window.drawer_is_open());
    assert!(window.view(HOME, "a", "term-1").is_some());

    window.take(Input::Select(Some(id("b"))));
    window.update_ended();
    assert!(!window.drawer_is_open());
}

#[test]
fn a_drawer_opens_on_launch_only_as_the_user_left_it_and_opened_none_since() {
    let (mut closed, server) = window(false);
    closed.hear(server, listed(&[("a", "term-1")]));
    assert!(!closed.state.restores_drawer());

    let (mut opened, server) = window(true);
    opened.hear(server, listed(&[("b", "term-1")]));
    // One for the panel opens no drawer.
    opened.use_terminals(
        "a",
        TerminalAct::ToPanel {
            terminal: None,
            fresh: true,
        },
    );
    opened.take(Input::Select(Some(id("b"))));
    assert!(opened.state.restores_drawer());
    opened.take(Input::Select(Some(id("a"))));
    opened.use_terminals("a", TerminalAct::New);
    opened.take(Input::Select(Some(id("b"))));
    assert!(!opened.state.restores_drawer());
}

impl Window {
    /// Asks this of the thread on screen, and gives where the keys go then.
    fn asks(&mut self, ask: TerminalAsk) -> Option<Refocus> {
        let place = self.state.place();
        self.take(Input::At(place, Ask::Terminals(ask)))
            .effects
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Refocus(keys) => Some(keys),
                Effect::DrawerClosed => None,
                other @ (Effect::Tell(_)
                | Effect::NoProjectRefused(_)
                | Effect::Moved
                | Effect::ServerCame
                | Effect::PanelCame(_)
                | Effect::PanelTaken { .. }
                | Effect::TreesMoved
                | Effect::BesideMoved
                | Effect::SideChatEnded { .. }
                | Effect::AskForSdk { .. }
                | Effect::LookFor(..)
                | Effect::TitleKept
                | Effect::ServerGone
                | Effect::DeviceListShown
                | Effect::TitleFailed(_)
                | Effect::Accounts(_)
                | Effect::HeldBack(_)
                | Effect::WorkflowActFailed { .. }
                | Effect::FormAnswered { .. }
                | Effect::Git(_)
                | Effect::Save(_)
                | Effect::Leave(_)
                | Effect::Compose(_)
                | Effect::DraftBack(_)
                | Effect::EditOvertaken(_)
                | Effect::AnswerOn(_)
                | Effect::AnswerCarried(..)
                | Effect::AnswerRefused(_)) => panic!("{other:?}"),
            })
    }

    fn asks_to(&mut self, act: TerminalAct) -> Option<Refocus> {
        self.asks(TerminalAsk::Act(act))
    }

    /// Where the thread `a` has its terminals: those of the drawer, then those of
    /// the panel.
    fn layout(&self) -> (Vec<&str>, Vec<&str>) {
        let terminals = self.server(HOME).terminals();
        let drawer = terminals.drawer_tabs(&id("a"));
        let panel = terminals.panel(&id("a"));
        (
            drawer.into_iter().map(|tab| tab.id.as_str()).collect(),
            panel.iter().map(String::as_str).collect(),
        )
    }
}

fn to_panel(terminal: Option<&str>) -> TerminalAct {
    TerminalAct::ToPanel {
        terminal: terminal.map(str::to_owned),
        fresh: terminal.is_none(),
    }
}

#[test]
fn the_keys_go_to_the_terminal_the_user_asked_for() {
    let (mut window, _) = window(false);
    let tab = |terminal: &str| Some(Refocus::Tab(terminal.into()));
    let drawer = Some(Refocus::Drawer);
    assert_eq!(window.asks_to(TerminalAct::Toggle), drawer);
    assert_eq!(window.asks_to(TerminalAct::New), drawer);
    assert_eq!(window.asks_to(TerminalAct::Step(1)), drawer);
    assert_eq!(window.asks_to(TerminalAct::Select("term-2".into())), drawer);
    assert_eq!(window.asks_to(to_panel(None)), tab("term-3"));
    assert_eq!(window.asks_to(to_panel(Some("term-1"))), tab("term-1"));
    assert_eq!(window.layout(), (vec!["term-2"], vec!["term-3", "term-1"]));
    let back = TerminalAct::ToDrawer("term-3".into());
    assert_eq!(window.asks_to(back), drawer);
    // The drawer closes, by which they go to the conversation.
    assert_eq!(window.asks_to(TerminalAct::Toggle), drawer);
    for (terminal, keys) in [("term-1", Refocus::Panel), ("term-2", Refocus::Drawer)] {
        assert_eq!(window.asks(TerminalAsk::Close(terminal.into())), Some(keys));
    }
    assert_eq!(window.layout(), (vec!["term-3"], vec![]));
}

#[test]
fn a_control_of_a_terminal_that_ended_or_moved_does_nothing() {
    let (mut window, _) = window(false);
    window.asks_to(TerminalAct::New);
    window.asks_to(to_panel(None));
    let moved = || {
        [
            TerminalAsk::Act(TerminalAct::Select("term-2".into())),
            TerminalAsk::Act(to_panel(Some("term-2"))),
            TerminalAsk::Act(TerminalAct::ToDrawer("term-1".into())),
        ]
    };
    let gone = |terminal: &str| {
        [
            TerminalAsk::Act(TerminalAct::Select(terminal.into())),
            TerminalAsk::Act(to_panel(Some(terminal))),
            TerminalAsk::Act(TerminalAct::ToDrawer(terminal.into())),
            TerminalAsk::Close(terminal.into()),
        ]
    };
    for ask in moved().into_iter().chain(gone("term-9")) {
        let out = window.take(Input::At(window.state.place(), Ask::Terminals(ask)));
        assert!(out.effects.is_empty() && out.requests.is_empty());
        assert_eq!(window.layout(), (vec!["term-1"], vec!["term-2"]));
    }
}

#[test]
fn what_was_asked_of_a_thread_the_window_left_touches_no_terminal() {
    let (mut window, _) = window(false);
    window.asks_to(TerminalAct::New);
    let left = window.state.place();
    window.take(Input::Select(Some(id("b"))));
    window.asks_to(TerminalAct::New);
    for ask in [
        TerminalAsk::Act(TerminalAct::Toggle),
        TerminalAsk::Act(TerminalAct::New),
        TerminalAsk::Close("term-1".into()),
    ] {
        let out = window.take(Input::At(left, Ask::Terminals(ask)));
        assert!(out.effects.is_empty() && out.requests.is_empty());
    }
    for thread in ["a", "b"] {
        let terminals = window.server(HOME).terminals();
        assert_eq!(terminals.tabs(&id(thread)).len(), 1);
        assert!(terminals.is_open(&id(thread)));
    }
}

#[test]
fn no_terminal_starts_without_a_folder() {
    let (mut window, server) = window(false);
    let mut rows = two_threads(None);
    rows["snapshot"]["projects"] = json!([]);
    window.shell(server, rows);
    for act in [TerminalAct::Toggle, TerminalAct::New, to_panel(None)] {
        assert_eq!(window.asks_to(act), None);
    }
    assert_eq!(window.layout(), (vec![], vec![]));
}
