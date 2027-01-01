//! For how long the containers of this computer are followed, and which folders have their
//! compose project marked.

use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::ids::ThreadId;

use super::super::super::{PanelChange, ShownDocker, TabChange};
use super::*;

const DOCKER: PanelTab = PanelTab::Tool(ToolTab::Docker);

fn select(thread: &str) -> Input {
    Input::Select(Some(ThreadId(thread.into())))
}

impl Window {
    fn docker_tab(&mut self, change: TabChange) {
        let slot = self.state.panel().slot();
        self.take(Input::Panel(PanelChange::In(slot, change)));
    }

    fn docker(&self) -> Option<ShownDocker> {
        let shown = self.state.shown().docker;
        assert_eq!(
            self.state.open().docker,
            shown.as_ref().map(|shown| shown.id)
        );
        shown
    }

    fn folders(&self) -> Vec<String> {
        self.docker().unwrap().folders
    }
}

/// A window on the thread `a`, which works in its project's folder as `b` does in a
/// worktree. The project `none` is the No project.
fn window() -> (Window, ServerId, Value) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.config(
        server,
        json!({ "providers": [], "scratchWorkspaceRoot": SCRATCH }),
    );
    let mut rows = rows("idle");
    let snapshot = &mut rows["snapshot"];
    let project = &mut snapshot["projects"][0];
    project["workspaceRoot"] = json!("/project");
    let mut none = project.clone();
    none["id"] = json!("none");
    none["workspaceRoot"] = json!(SCRATCH);
    let mut a = snapshot["threads"][0].clone();
    a["id"] = json!("a");
    a["projectId"] = json!("project");
    let mut b = a.clone();
    b["id"] = json!("b");
    b["worktreePath"] = json!("/worktree");
    let mut c = a.clone();
    c["id"] = json!("c");
    c["projectId"] = json!("none");
    c["worktreePath"] = json!("/scratch/c");
    snapshot["threads"] = json!([a, b, c]);
    let project = snapshot["projects"][0].clone();
    snapshot["projects"] = json!([project, none]);
    window.shell(server, rows.clone());
    window.shell(server, json!({ "kind": "synchronized" }));
    window.take(select("a"));
    (window, server, rows)
}

#[test]
fn one_engine_is_followed_from_the_first_tab_to_the_last() {
    let (mut window, _, _) = window();
    assert_eq!(window.docker(), None);
    window.docker_tab(TabChange::Open(DOCKER));
    let id = window.docker().unwrap().id;
    window.take(select("b"));
    window.docker_tab(TabChange::Open(DOCKER));
    window.docker_tab(TabChange::Close(DOCKER));
    assert_eq!(window.docker().unwrap().id, id, "the other thread has it");
    window.take(select("a"));
    window.docker_tab(TabChange::Close(DOCKER));
    assert_eq!(window.docker(), None);

    // Closed and opened within one update of the window, it is another one, which has to
    // be told its folders though they are the same.
    window.docker_tab(TabChange::Open(DOCKER));
    let before = window.docker().unwrap();
    window.docker_tab(TabChange::Close(DOCKER));
    window.docker_tab(TabChange::Open(DOCKER));
    let after = window.docker().unwrap();
    assert_eq!(after.folders, before.folders);
    assert_ne!(after, before);
    window.take(Input::ServerLeft);
    assert_eq!(window.docker(), None);
}

#[test]
fn the_folders_are_those_of_the_thread_or_the_new_thread_on_screen() {
    let (mut window, server, mut rows) = window();
    window.docker_tab(TabChange::Open(DOCKER));
    assert_eq!(window.folders(), ["/project"]);
    window.take(select("b"));
    assert_eq!(window.folders(), ["/worktree", "/project"]);
    // The folder of the No project holds those of its other threads.
    window.take(select("c"));
    assert_eq!(window.folders(), ["/scratch/c"]);

    // At once, not as the rows change next.
    window.take(new_thread("project"));
    assert_eq!(window.folders(), ["/project"]);
    window.take(new_thread("none"));
    assert!(window.folders().is_empty());
    window.take(Input::Select(None));
    assert!(window.folders().is_empty());

    window.take(select("a"));
    rows["snapshot"]["projects"][0]["workspaceRoot"] = json!("/moved");
    window.shell(server, rows);
    assert_eq!(window.folders(), ["/moved"]);
}
