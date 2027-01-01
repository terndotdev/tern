//! What the sidebar says of the servers and of the threads they list.

use tern_git::status_reads::Reread;
use tern_protocol::shell::ThreadShell;
use tern_protocol::vcs::VcsStatus;
use tern_sidebar::hover_card::Checkout;

use super::super::super::{GitChange, GitRequest, ServerStatus, Threads};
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
