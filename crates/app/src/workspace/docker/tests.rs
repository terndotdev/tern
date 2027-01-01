//! Which threads have the Docker tab, for how long its containers are followed and whose
//! projects are marked. It runs on a fake engine here, never on the computer's own
//! ([`Workspace::new_docker_panel`]).

use gpui_kit::{Entity, EntityId, TestAppContext, VisualTestContext};
use tern_backend::Backend;
use tern_connections::servers::ServerKey;
use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::ids::{ProjectId, ThreadId};

use crate::workspace::Workspace;
use crate::workspace::test_support::{self, FOLDER, SERVER, open_window};

const HERE: &str = "ws://127.0.0.1:4999";
const DOCKER: PanelTab = PanelTab::Tool(ToolTab::Docker);

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// A window on a server of this computer, whose thread `b` works in a worktree.
fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| {
        let mut shell = this.shell().clone();
        shell.threads[1].worktree_path = Some("/worktree".into());
        let here = ServerKey(HERE.into());
        this.add_server(&here, Backend::unconnected(), shell, cx);
        this.switch_to(&here, cx);
    });
    (workspace, cx)
}

fn select(workspace: &Entity<Workspace>, thread: &str, cx: &mut VisualTestContext) {
    let thread = ThreadId(thread.into());
    workspace.update(cx, |this, cx| this.select(Some(thread), cx));
    cx.run_until_parked();
}

fn toggle(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| this.toggle_docker(cx));
    cx.run_until_parked();
}

/// What draws the containers, and the folders whose projects are marked in it.
fn shown(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> Option<(EntityId, Vec<String>)> {
    workspace.read_with(cx, |this, cx| {
        let docker = this.docker_panel()?;
        Some((docker.entity_id(), docker.read(cx).folders().to_vec()))
    })
}

fn has_tab(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |this, _| this.panel().tabs().contains(&DOCKER))
}

#[test]
fn the_containers_are_followed_while_any_thread_has_their_tab() {
    run("followed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn followed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    select(&workspace, "a", cx);
    assert_eq!(shown(&workspace, cx), None);
    toggle(&workspace, cx);
    let (docker, folders) = shown(&workspace, cx).unwrap();
    assert_eq!(folders, [FOLDER]);

    // One engine for all threads, with the folders of the one on screen.
    select(&workspace, "b", cx);
    assert!(!has_tab(&workspace, cx));
    let folders = |folders: &[&str]| folders.iter().map(|name| name.to_string()).collect();
    let of_b: Vec<String> = folders(&["/worktree", FOLDER]);
    toggle(&workspace, cx);
    assert_eq!(shown(&workspace, cx), Some((docker, of_b)));
    toggle(&workspace, cx);
    assert!(!has_tab(&workspace, cx));
    assert_eq!(shown(&workspace, cx).unwrap().0, docker);

    // It ends with the last tab, and as the window leaves the server.
    select(&workspace, "a", cx);
    toggle(&workspace, cx);
    assert_eq!(shown(&workspace, cx), None);
    toggle(&workspace, cx);
    assert!(shown(&workspace, cx).unwrap().0 != docker);
    workspace.update(cx, |this, cx| {
        this.switch_to(&ServerKey(SERVER.into()), cx);
    });
    assert_eq!(shown(&workspace, cx), None);

    // The containers of a server on another computer are not here.
    select(&workspace, "a", cx);
    toggle(&workspace, cx);
    assert!(!has_tab(&workspace, cx));
    assert_eq!(shown(&workspace, cx), None);
}

/// The tab lost the folder as a new thread opened, and with it the mark on its project,
/// until something changed in the list of threads.
#[test]
fn the_project_of_a_new_thread_is_marked_at_once() {
    run("draft_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn draft_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    select(&workspace, "b", cx);
    toggle(&workspace, cx);
    let new_thread = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        let project = ProjectId("project".into());
        workspace.update(cx, |this, cx| this.new_thread(project, cx));
        cx.run_until_parked();
    };
    new_thread(&workspace, cx);
    // Also where the tab of another thread is all that keeps it.
    assert_eq!(shown(&workspace, cx).unwrap().1, [FOLDER]);
    toggle(&workspace, cx);
    assert!(has_tab(&workspace, cx));
    assert_eq!(shown(&workspace, cx).unwrap().1, [FOLDER]);
    select(&workspace, "b", cx);
    new_thread(&workspace, cx);
    assert_eq!(shown(&workspace, cx).unwrap().1, [FOLDER]);
}
