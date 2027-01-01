//! What the sidebar says of the servers and of the threads they list, and what the user
//! picks, searches for and goes to in it.

use tern_git::status_reads::Reread;
use tern_protocol::ids::{MessageId, ThreadId};
use tern_protocol::search::ThreadSearchMatch;
use tern_protocol::shell::{ThreadLocation, ThreadShell};
use tern_protocol::vcs::VcsStatus;
use tern_sidebar::Shelf;
use tern_sidebar::awaited::Origin;
use tern_sidebar::hover_card::Checkout;
use tern_sidebar::menus::PickedAction;
use tern_sidebar::row_layout::{Item, Line};
use tern_sidebar::search::DEBOUNCE_MS;

use super::super::super::{
    Click, GitChange, GitRequest, Reply, ServerStatus, SidebarChange, SidebarPrefs, Threads,
};
use super::*;

/// The row of the thread `id` of the server at `origin`.
fn row(window: &Window, origin: &str, id: &str) -> ThreadShell {
    let shell = window.server(origin).shell();
    let mut threads = shell.threads.iter();
    let row = threads.find(|thread| thread.id.0 == id);
    row.expect("it is listed").clone()
}

/// The threads `a`, in a worktree, and `b`, in its project's folder. Both are in `project`,
/// whose folder is `folder`.
fn in_project(folder: &str) -> Value {
    let mut rows = rows("idle");
    rows["snapshot"]["projects"][0]["workspaceRoot"] = json!(folder);
    let mut b = rows["snapshot"]["threads"][0].clone();
    rows["snapshot"]["threads"][0]["worktreePath"] = json!("/worktrees/a");
    b["id"] = json!("b");
    let threads = rows["snapshot"]["threads"].as_array_mut();
    threads.expect("the rows list threads").push(b);
    rows
}

#[test]
fn a_server_is_told_by_its_link_and_whether_its_threads_came() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let status = |window: &Window, expected| {
        assert_eq!(window.server(HOME).status(), expected);
    };
    status(&window, ServerStatus::Connecting);
    window.link(home, Link::Connected);
    status(&window, ServerStatus::Loading);
    window.shell(home, rows("idle"));
    status(&window, ServerStatus::Loading);
    window.shell(home, json!({ "kind": "synchronized" }));
    status(&window, ServerStatus::Connected);
    window.link(home, Link::Disconnected("It went.".into()));
    status(&window, ServerStatus::Disconnected("It went."));
    window.link(home, Link::Unencrypted);
    status(&window, ServerStatus::Unencrypted);
}

#[test]
fn servers_of_one_name_are_told_apart_by_their_address() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let away = window.follow(AWAY, "token");
    let name = |window: &Window, origin| window.state.server_name(&key(origin));
    assert_eq!(name(&window, HOME).as_deref(), Some(key(HOME).label()));

    let named = |label: &str| {
        let environment = json!({ "environmentId": "one", "label": label });
        json!({ "environment": environment, "providers": [] })
    };
    window.config(home, named("Desk"));
    window.config(away, named("Attic"));
    assert_eq!(name(&window, HOME).as_deref(), Some("Desk"));
    window.config(away, named("Desk"));
    let desk = |origin| format!("{} (Desk)", key(origin).label());
    let names = [(key(HOME), desk(HOME)), (key(AWAY), desk(AWAY))];
    assert_eq!(window.state.server_names(), names);
    assert_eq!(name(&window, "wss://unknown.invalid"), None);
}

#[test]
fn a_branch_is_told_as_it_was_read_on_the_server_on_screen() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let away = window.follow(AWAY, "token");
    for server in [home, away] {
        window.link(server, Link::Connected);
        window.shell(server, in_project("/project"));
    }
    let (a, b) = (row(&window, HOME, "a"), row(&window, HOME, "b"));
    let checkout = |window: &Window, origin, expected| {
        assert_eq!(window.state.checkout_on(&key(origin), &a), expected);
    };
    checkout(&window, HOME, Checkout::Reading);
    checkout(&window, AWAY, Checkout::RecordedOnly);

    let show = GitChange::BranchesShow {
        of: Threads::All,
        reread: Reread::Never,
    };
    let out = window.take(Input::Git(show));
    let mut asked = 0;
    for request in out.requests {
        let Request::Git { request, .. } = request else {
            continue;
        };
        let GitRequest::ReadStatus {
            request,
            folder,
            branch_alone,
        } = request
        else {
            continue;
        };
        asked += 1;
        let status = (folder == "/worktrees/a").then(|| VcsStatus {
            is_repo: true,
            ref_name: Some("topic".into()),
            ..VcsStatus::default()
        });
        window.take(Input::Git(GitChange::StatusRead {
            request,
            folder,
            branch_alone,
            status,
        }));
    }
    assert_eq!(asked, 2);
    checkout(&window, HOME, Checkout::Branch("topic"));
    assert_eq!(window.state.checkout(&b), Checkout::Unavailable);
    checkout(&window, AWAY, Checkout::RecordedOnly);

    window.link(home, Link::Disconnected("It went.".into()));
    checkout(&window, HOME, Checkout::RecordedOnly);
}

#[test]
fn a_thread_without_a_project_has_no_branch_to_read() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    window.link(home, Link::Connected);
    window.config(home, config());
    window.shell(home, in_project(SCRATCH));
    let a = row(&window, HOME, "a");
    assert!(window.server(HOME).is_without_project(&a));
    assert_eq!(window.state.checkout(&a), Checkout::RecordedOnly);

    window.shell(home, in_project("/project"));
    assert!(!window.server(HOME).is_without_project(&a));
    assert_eq!(window.state.checkout(&a), Checkout::Reading);
}

/// The rows of a server that lists these threads, each with these fields as well.
fn listed(threads: &[(&str, Value)]) -> Value {
    let mut rows = in_project("/project");
    let row = rows["snapshot"]["threads"][1].clone();
    let threads = threads.iter().map(|(id, change)| {
        let mut row = row.clone();
        row["id"] = json!(id);
        row["title"] = json!(id);
        for (field, value) in change.as_object().unwrap() {
            row[field] = value.clone();
        }
        row
    });
    rows["snapshot"]["threads"] = threads.collect();
    rows
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// A window on the thread `a` of a server that lists `a`, `b` and `c` in this order.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    window.link(home, Link::Connected);
    window.shell(home, listed(&["a", "b", "c"].map(|id| (id, json!({})))));
    window.take(Input::Select(Some(id("a"))));
    (window, home)
}

impl Window {
    fn sidebar(&mut self, change: SidebarChange) -> Out {
        self.take(Input::Sidebar(change))
    }

    fn click(&mut self, thread: &str, click: Click) -> Out {
        let (thread, time) = (id(thread), self.time());
        self.sidebar(SidebarChange::Clicked {
            thread,
            click,
            time,
        })
    }

    fn picked(&self) -> Vec<&str> {
        let picked = self.state.picked().threads().iter();
        picked.map(|thread| thread.0.as_str()).collect()
    }

    fn selected(&self) -> Option<&str> {
        self.state.selected().map(|thread| thread.0.as_str())
    }

    /// Which servers are asked for which messages by what comes next, as `wait` passes.
    fn asks_after(&mut self, wait: Duration) -> Vec<(ServerId, String)> {
        self.now += wait;
        let time = self.time();
        let requests = self.take(Input::Woke(time)).requests.into_iter();
        let asked = requests.filter_map(|request| {
            let Request::SearchMessages { server, query } = request else {
                return None;
            };
            Some((server, query))
        });
        asked.collect()
    }
}

const PAUSE: Duration = Duration::from_millis(DEBOUNCE_MS);

#[test]
fn the_messages_are_searched_once_the_user_pauses_and_on_the_next_server_too() {
    let (mut window, home) = window();
    let away = window.follow(AWAY, "token");
    window.link(away, Link::Connected);
    window.sidebar(SidebarChange::Search("nee".into()));
    let half = PAUSE / 2;
    assert!(window.asks_after(half).is_empty());
    window.sidebar(SidebarChange::Search("needle".into()));
    assert!(window.asks_after(half).is_empty(), "the pause starts over");
    assert!(window.state.wakes().earliest() <= window.now + half);
    assert_eq!(window.asks_after(half), [(home, "needle".into())]);
    assert!(window.asks_after(PAUSE).is_empty(), "it asks once");

    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    assert_eq!(window.asks_after(PAUSE), [(away, "needle".into())]);
    // What is too short for the messages asks for nothing, nor does a server that is gone.
    window.sidebar(SidebarChange::Search("n".into()));
    assert!(window.asks_after(PAUSE).is_empty());
    window.sidebar(SidebarChange::Search("needle".into()));
    window.take(Input::ServerLeft);
    window.take(Input::ServerDropped(key(AWAY)));
    assert_eq!(window.asks_after(PAUSE), [(home, "needle".into())]);
}

#[test]
fn only_the_answer_of_the_server_on_screen_to_what_is_typed_now_counts() {
    let (mut window, home) = window();
    let away = window.follow(AWAY, "token");
    window.sidebar(SidebarChange::Search("needle".into()));
    let found = |server, query: &str| SidebarChange::Found {
        server,
        query: query.into(),
        matches: vec![ThreadSearchMatch {
            thread_id: id("b"),
            project_id: ProjectId("project".into()),
            snippet: "here is the needle".into(),
            message_id: Some(MessageId("message".into())),
        }],
    };
    for (late, is_listed) in [
        (found(home, "need"), false),
        (found(away, "needle"), false),
        (found(home, "needle"), true),
    ] {
        window.sidebar(late);
        let listed = window.state.found_in_messages().into_iter();
        assert_eq!(listed.map(|row| &row.id).eq([&id("b")]), is_listed);
    }
    // What was just answered is not asked for again.
    window.sidebar(SidebarChange::Search("needle ".into()));
    assert!(window.asks_after(PAUSE).is_empty());

    // The thread opens at the message, and another just opens.
    assert!(window.click("c", Click::Open).reply.is_none());
    let Some(Reply::FindAt(at)) = window.click("b", Click::Open).reply else {
        panic!("find opens");
    };
    assert_eq!(at.message, Some(MessageId("message".into())));
    assert_eq!(window.selected(), Some("b"));
}

#[test]
fn the_picked_threads_are_those_that_the_server_on_screen_lists() {
    let (mut window, home) = window();
    window.click("c", Click::PickTo);
    assert_eq!(window.picked(), ["a", "b", "c"]);
    window.shell(home, listed(&["a", "c"].map(|id| (id, json!({})))));
    assert_eq!(window.picked(), ["a", "c"]);
    window.click("a", Click::Pick);
    assert_eq!((window.picked(), window.selected()), (vec!["c"], Some("a")));
    window.take(Input::ServerLeft);
    assert!(window.picked().is_empty());
}

#[test]
fn an_action_goes_for_the_picked_threads_that_it_changes() {
    let (mut window, home) = window();
    // One of each: with an answer that was not read, settled, with no answer, and read.
    let answered = |visited: &str| {
        let ended = "2026-12-01T11:00:00Z";
        json!({ "status": "completed", "latestRunCompletedAt": ended, "lastVisitedAt": visited })
    };
    let threads = [
        ("a", answered("2026-12-01T10:00:00Z")),
        ("b", json!({ "settledOverride": "settled" })),
        ("c", json!({})),
        ("d", answered("2026-12-01T11:30:00Z")),
    ];
    for (action, sends, to) in [
        (PickedAction::MarkRead, "thread.visit", "a"),
        (PickedAction::MarkUnread, "thread.mark-unread", "d"),
        (PickedAction::Settle, "thread.settle", "a c d"),
        (PickedAction::Archive, "thread.archive", "a b c d"),
    ] {
        window.shell(home, listed(&threads));
        window.sidebar(SidebarChange::ClearPicked);
        for (thread, _) in &threads {
            window.take(Input::Select(None));
            window.click(thread, Click::Pick);
        }
        let out = window.sidebar(SidebarChange::ActOnPicked(action));
        let sent = out.requests.into_iter().filter_map(|request| {
            let Request::Dispatch { command, .. } = request else {
                return None;
            };
            let command = serde_json::to_value(command).unwrap();
            assert_eq!(command["type"], sends);
            Some(command["threadId"].as_str().unwrap().to_owned())
        });
        assert_eq!(sent.collect::<Vec<_>>().join(" "), to, "{action:?}");
        assert!(window.picked().is_empty());
        // Each goes again, as another server would take it.
        window.take(Input::ServerLeft);
        window.take(Input::ServerShown(key(HOME)));
    }
}

#[test]
fn the_shortcuts_go_by_the_list_as_the_sidebar_shows_it() {
    let (mut window, home) = window();
    let (later, done) = (
        json!({ "snoozedUntil": "2026-12-01T12:30:00Z" }),
        json!({ "settledOverride": "settled" }),
    );
    let threads = [
        ("a", json!({})),
        ("b", later),
        ("c", json!({})),
        ("d", done),
    ];
    window.shell(home, listed(&threads));
    let time = window.time();
    let step = |by| SidebarChange::Step { by, time };
    window.sidebar(step(1));
    assert_eq!(window.selected(), Some("c"));
    window.sidebar(step(1));
    assert_eq!(window.selected(), Some("c"), "it ends there");
    window.sidebar(SidebarChange::ToggleShelf(Shelf::Settled));
    window.sidebar(step(1));
    assert_eq!(window.selected(), Some("d"));
    // The snooze ends at that time, whatever the sidebar drew last.
    let to = |to, time| SidebarChange::Jump { to, time };
    window.sidebar(to(1, "2026-12-01T12:31:00Z".parse().unwrap()));
    assert_eq!(window.selected(), Some("b"));
    window.sidebar(to(9, time));
    assert_eq!(window.selected(), Some("b"));

    // Its group is folded, or what is searched for is not in it.
    let prefs = SidebarPrefs {
        collapsed: ["folder:/project".into()].into(),
        ..SidebarPrefs::default()
    };
    window.sidebar(SidebarChange::Prefs(prefs));
    window.sidebar(to(0, time));
    assert_eq!(window.selected(), Some("d"));
    window.sidebar(SidebarChange::Search("c".into()));
    window.sidebar(to(0, time));
    assert_eq!(window.selected(), Some("c"));
}

#[test]
fn the_thread_after_a_settled_one_opens_with_the_answer() {
    let (mut window, home) = window();
    let settles = |window: &mut Window, thread: &str| {
        let (threads, origin) = (vec![id(thread)], Origin::Sidebar);
        let out = window.take(Input::Settle { threads, origin });
        let [Request::Dispatch { command, .. }] = &out.requests[..] else {
            panic!("it goes");
        };
        command.id().clone()
    };
    // The user's own order is that of the list.
    let mut prefs = SidebarPrefs::default();
    let listing = window.state.sidebar_listing(window.time());
    let (group, c, b) = ("folder:/project", id("c"), id("b"));
    let sorted = &mut prefs.settings;
    assert!(sorted.move_thread(HOME, &listing, group, &c, &b, false));
    window.sidebar(SidebarChange::Prefs(prefs));
    let settle = settles(&mut window, "a");
    window.take(command_answered(home, settle, Some(2)));
    assert_eq!(window.selected(), Some("c"));

    // Another server answers for its own threads alone.
    let away = window.follow(AWAY, "token");
    window.link(away, Link::Connected);
    window.shell(away, listed(&[("z", json!({}))]));
    let settle = settles(&mut window, "c");
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    window.take(Input::Select(Some(id("z"))));
    window.take(command_answered(home, settle, Some(3)));
    assert_eq!(window.selected(), Some("z"));
}

/// What a server sends of a thread, as the change of its rows with this number.
fn updated(server: ServerId, sequence: u64, thread: ThreadShell, time: Timestamp) -> Input {
    Input::Shell {
        server,
        item: ShellStreamItem::ThreadUpdated {
            sequence,
            location: ThreadLocation::Active,
            thread: Box::new(thread),
        },
        time,
    }
}

#[test]
fn the_branches_are_asked_for_once_where_the_sidebar_shows_them() {
    let (mut window, home) = window();
    let asks = |window: &mut Window| -> Vec<String> {
        if !window.state.lags() {
            return Vec::new();
        }
        let requests = window.update_ended().requests.into_iter();
        let folders = requests.filter_map(|request| {
            let Request::Git { request, .. } = request else {
                return None;
            };
            let GitRequest::ReadStatus { folder, .. } = request else {
                return None;
            };
            Some(folder)
        });
        folders.collect()
    };
    let shown = |line| {
        let mut prefs = SidebarPrefs::default();
        prefs.settings.row_layout.move_item(Item::Branch, line);
        SidebarChange::Prefs(prefs)
    };
    window.sidebar(shown(Line::Bottom));
    // That of the thread on screen was asked for as it opened.
    assert_eq!(asks(&mut window), [""; 0]);
    let worktree = |id: &str, path: &str| {
        let mut row = row_of(id);
        row.worktree_path = Some(path.into());
        row
    };
    let time = window.time();
    window.take(updated(home, 2, worktree("b", "/worktrees/b"), time));
    assert_eq!(asks(&mut window), ["/worktrees/b"]);
    window.take(updated(home, 3, worktree("c", "/worktrees/b"), time));
    assert_eq!(asks(&mut window), [""; 0]);

    // Nothing is asked for what does not show. It is once it does.
    window.sidebar(SidebarChange::Hidden(true));
    window.take(updated(home, 4, worktree("c", "/worktrees/c"), time));
    assert_eq!(asks(&mut window), [""; 0]);
    window.sidebar(SidebarChange::Hidden(false));
    assert_eq!(asks(&mut window), ["/worktrees/c"]);
    window.sidebar(shown(Line::Hidden));
    window.take(updated(home, 5, worktree("d", "/worktrees/d"), time));
    assert_eq!(asks(&mut window), [""; 0]);
    window.sidebar(shown(Line::Bottom));
    assert_eq!(asks(&mut window), ["/worktrees/d"]);

    // Another connection knows none of them.
    window.link(home, Link::Disconnected("It went.".into()));
    assert_eq!(asks(&mut window), [""; 0]);
    window.link(home, Link::Connected);
    let mut asked = asks(&mut window);
    asked.sort();
    assert_eq!(
        asked.len(),
        3,
        "as many as are read at once beside that on screen: {asked:?}"
    );
}

fn row_of(id: &str) -> ThreadShell {
    tern_core::testing::thread(id, "project", id, BEGAN)
}
