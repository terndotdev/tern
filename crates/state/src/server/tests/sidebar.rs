//! What the sidebar says of the servers and of the threads they list, and what the user
//! searches for in it.

use tern_git::status_reads::Reread;
use tern_protocol::ids::{MessageId, ThreadId};
use tern_protocol::search::ThreadSearchMatch;
use tern_protocol::shell::ThreadShell;
use tern_protocol::vcs::VcsStatus;
use tern_sidebar::hover_card::Checkout;
use tern_sidebar::search::DEBOUNCE_MS;

use super::super::super::{GitChange, GitRequest, ServerStatus, SidebarChange, Threads};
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

    // It opens at the message.
    assert_eq!(window.state.message_found_in(&id("c")), None);
    let at = window.state.message_found_in(&id("b"));
    let at = at.expect("the message that was found");
    assert_eq!(at.message, Some(MessageId("message".into())));
}
