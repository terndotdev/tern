//! Which conversation shows beside the thread, what it is given and what its composer
//! changes.

use tern_conversation::side_chat::Fork;
use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::ids::ThreadId;

use super::super::super::{Beside, PanelChange, SideChatChange, SubagentChange, TabChange, Target};
use super::*;

const CHANGES: PanelTab = PanelTab::Tool(ToolTab::Changes);

pub(super) fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

pub(super) fn subagent(child: &str) -> PanelTab {
    PanelTab::Subagent(id(child))
}

/// The rows of `threads`, each with the folder it works in.
pub(super) fn listing(threads: &[(&str, &str)]) -> Value {
    let mut rows = rows("idle");
    let row = rows["snapshot"]["threads"][0].clone();
    let threads = threads.iter().map(|(id, folder)| {
        let mut row = row.clone();
        row["id"] = json!(id);
        row["worktreePath"] = json!(folder);
        row
    });
    rows["snapshot"]["threads"] = threads.collect();
    rows
}

/// A window on the thread `a` of a server that lists `b` and `child` too.
pub(super) fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(home, Link::Connected);
    window.config(
        home,
        json!({ "providers": [{
            "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
            "status": "ready", "supportedRuntimeModes": ["full-access"],
            "models": [{ "slug": "fake-model", "name": "Fake" }],
        }] }),
    );
    let threads = [("a", "/a"), ("b", "/b"), ("child", "/child")];
    window.shell(home, listing(&threads));
    window.shell(home, json!({ "kind": "synchronized" }));
    window.take(select("a"));
    (window, home)
}

pub(super) fn select(thread: &str) -> Input {
    Input::Select(Some(id(thread)))
}

/// Forks `parent` into the side chat `side`, which opens at once where that is listed.
pub(super) fn side_chat(parent: &str, side: &str) -> Input {
    Input::SideChats(SideChatChange::Start(Fork {
        parent: id(parent),
        side: id(side),
    }))
}

/// What `out` has the server stream beside, each time, and whether the window follows.
fn beside_of(out: Out) -> (Vec<Option<ThreadId>>, usize) {
    let requests = out.requests.into_iter();
    let streams = requests.filter_map(|request| {
        let Request::FollowBeside { thread, .. } = request else {
            return None;
        };
        Some(thread)
    });
    let effects = out.effects.iter();
    let moved = effects.filter(|effect| matches!(effect, Effect::BesideMoved));
    (streams.collect(), moved.count())
}

impl Window {
    pub(super) fn tab(&mut self, change: TabChange) -> Out {
        let slot = self.state.panel().slot();
        self.take(Input::Panel(PanelChange::In(slot, change)))
    }

    fn shows_beside(&self) -> Beside {
        self.state.beside().shows
    }
}

#[test]
fn the_conversation_beside_is_that_of_the_tab_that_shows_one() {
    let (mut window, home) = window();
    let open = |tab| TabChange::Open(tab);
    let child = || Some(id("child"));
    assert_eq!(
        beside_of(window.tab(open(subagent("child")))),
        (vec![child()], 1)
    );
    assert_eq!(window.shows_beside(), Beside::Thread(id("child")));
    // Behind another tab it stays, and it stays as its own comes back.
    for change in [
        open(CHANGES),
        TabChange::Toggle,
        TabChange::Activate(subagent("child")),
    ] {
        assert_eq!(beside_of(window.tab(change)), (vec![], 0));
    }
    let shown = beside_of(window.take(side_chat("a", "b")));
    assert_eq!(shown, (vec![Some(id("b"))], 1));
    assert_eq!(window.state.beside_tab(), Some(PanelTab::SideChat(id("b"))));
    let close = SideChatChange::Close(id("b"));
    let next = beside_of(window.take(Input::SideChats(close)));
    assert_eq!(next, (vec![child()], 1), "the next one shows");

    // Another thread has none, and this one's comes back with it.
    assert_eq!(beside_of(window.take(select("b"))), (vec![None], 1));
    assert_eq!(beside_of(window.take(select("a"))), (vec![child()], 1));

    // It closes as the window leaves the server, which asks for nothing more.
    assert_eq!(beside_of(window.take(Input::ServerLeft)), (vec![None], 1));
    assert_eq!(window.shows_beside(), Beside::Nothing);
    assert_eq!(beside_of(window.take(select("a"))), (vec![], 0));
    assert_eq!(window.server(HOME).id(), home);
}

#[test]
fn the_conversation_beside_has_the_row_and_the_folder_of_its_thread() {
    let (mut window, home) = window();
    let given = |window: &Window| {
        let given = window.state.shown().beside;
        (given.row.map(|row| row.id.0), given.folder)
    };
    let of = |row: Option<&str>, folder: &str| (row.map(str::to_owned), Some(folder.to_owned()));
    assert_eq!(given(&window), of(None, "/a"));
    window.tab(TabChange::Open(subagent("child")));
    assert_eq!(given(&window), of(Some("child"), "/child"));
    // One that is not listed yet works in the folder of the thread on screen.
    window.tab(TabChange::Open(subagent("new")));
    assert_eq!(given(&window), of(None, "/a"));
    window.shell(home, listing(&[("a", "/a"), ("new", "/new")]));
    assert_eq!(given(&window), of(Some("new"), "/new"));
}

#[test]
fn a_new_subagent_shows_beside_the_thread_it_starts_from_while_that_is_listed() {
    let (mut window, home) = window();
    let opened = beside_of(window.take(Input::Subagents(SubagentChange::OpenNew)));
    assert_eq!(opened, (vec![], 1), "no thread is streamed for it");
    let new = Beside::NewSubagent(id("a"));
    let given = window.state.beside();
    assert_eq!((given.shows, given.row.unwrap().id), (new.clone(), id("a")));
    window.shell(home, listing(&[("b", "/b")]));
    assert_eq!(window.shows_beside(), Beside::Nothing);
    window.shell(home, listing(&[("a", "/a")]));
    assert_eq!(window.shows_beside(), new);
}

#[test]
fn the_composer_beside_changes_the_subagent_it_shows_and_no_side_chat() {
    let (mut window, _) = window();
    let target = |window: &Window| {
        let controls = window.state.shown().beside_controls;
        let shown = controls.map(|(place, target, controls)| {
            assert_eq!(place, window.state.place());
            assert_eq!(controls.model.runtime.unwrap().current, "full-access");
            target
        });
        assert_eq!(shown, window.state.beside_target());
        shown
    };
    assert_eq!(target(&window), None);
    window.tab(TabChange::Open(subagent("child")));
    assert_eq!(target(&window), Some(Target::Thread(id("child"))));
    window.take(side_chat("a", "b"));
    assert_eq!(target(&window), None, "it keeps what it was forked with");
    window.take(Input::Subagents(SubagentChange::OpenNew));
    assert_eq!(target(&window), Some(Target::NewSubagent(id("a"))));
}
