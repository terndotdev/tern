//! What the tools of the panel go by as the window goes elsewhere and the server says more.

use tern_core::panel::PanelTab;
use tern_protocol::ids::{ProjectId, ThreadId};

use super::super::super::{DevicesChange, PanelChange, ShownTools, TabChange};
use super::*;

fn select(thread: &str) -> Input {
    Input::Select(Some(ThreadId(thread.into())))
}

fn draft() -> Input {
    Input::Draft {
        project: ProjectId("project".into()),
        carries: false,
    }
}

/// A window on the thread `a` of the project, and `b` in a worktree with a pull request.
fn window() -> (Window, ServerId, Value) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    let mut rows = rows("idle");
    let snapshot = &mut rows["snapshot"];
    snapshot["projects"][0]["workspaceRoot"] = json!("/project");
    let mut b = snapshot["threads"][0].clone();
    b["id"] = json!("b");
    b["worktreePath"] = json!("/worktree");
    b["pullRequests"] = json!([{
        "host": "github.com", "repository": "owner/repo", "number": 1,
        "url": "https://github.com/owner/repo/pull/1",
        "source": "manual", "linkedAt": "2026-12-01T12:00:00Z", "snapshot": null
    }]);
    snapshot["threads"].as_array_mut().unwrap().push(b);
    window.shell(server, rows.clone());
    window.take(select("a"));
    (window, server, rows)
}

impl Window {
    fn tools(&self) -> ShownTools {
        self.state.shown().tools
    }
}

#[test]
fn they_go_by_the_thread_and_by_the_project_of_a_new_one() {
    let (mut window, server, _) = window();
    let a = window.tools();
    assert_eq!(a.server, Some(server));
    assert_eq!(a.folder.as_deref(), Some("/project"));
    assert_eq!(a.pull_request, None);

    window.take(select("b"));
    let b = window.tools();
    assert_ne!(b.panel, a.panel);
    assert_eq!(b.folder.as_deref(), Some("/worktree"));
    let (project, link) = b.pull_request.unwrap();
    assert_eq!((project.0.as_str(), link.number), ("project", 1));

    window.take(draft());
    let new = window.tools();
    assert_eq!((new.thread, new.pull_request), (None, None));
    assert_eq!(new.folder.as_deref(), Some("/project"));
    // A panel without a tab is made again as its thread comes back.
    window.take(select("a"));
    let panel = window.tools().panel;
    assert_eq!(window.tools(), ShownTools { panel, ..a });
}

#[test]
fn they_are_others_as_the_server_says_so_and_as_it_is_another() {
    let (mut window, server, mut rows) = window();
    let before = window.tools();
    assert_eq!(before.devices, None);
    window.shell(server, rows.clone());
    assert_eq!(window.tools(), before, "the same rows again");
    rows["snapshot"]["threads"][0]["worktreePath"] = json!("/moved");
    window.shell(server, rows);
    assert_eq!(window.tools().folder.as_deref(), Some("/moved"));

    // The devices are large, so they are told apart by when they came.
    let came = |window: &mut Window| {
        let devices = Box::default();
        window.take(Input::Devices(DevicesChange::Came { server, devices }));
        window.tools().devices
    };
    let first = came(&mut window);
    assert!(first.is_some());
    assert_ne!(came(&mut window), first);

    // Paired again, the server is asked anew, though all it shows is the same.
    let shown = window.tools();
    window.take(Input::ServerLeft);
    window.follow(HOME, "again");
    assert_ne!(window.tools().server, shown.server);
    assert_eq!(window.tools().folder, None);
}

#[test]
fn the_folder_for_xcode_is_there_while_the_mirrored_app_is_in_front() {
    let (mut window, ..) = window();
    assert_eq!(window.tools().mac_app, None);
    let slot = window.state.panel().slot();
    let change = |change| Input::Panel(PanelChange::In(slot, change));
    window.take(change(TabChange::Open(PanelTab::MacApp)));
    assert_eq!(window.tools().mac_app, Some(Some("/project".into())));
    let file = PanelTab::File("/project/a.rs".into());
    window.take(change(TabChange::Open(file)));
    assert_eq!(window.tools().mac_app, None);
}
