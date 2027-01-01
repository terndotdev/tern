//! What the dialogs that rename and remove threads, projects and servers send
//! once the user answers, to the server that they were opened for. The dialogs are
//! `tern_sidebar_view::dialogs`'s and `tern_connections_view::connect`'s.

use tern_connections_view::connect;
use tern_sidebar_view::dialogs;

use super::*;

pub(super) fn rename_thread_dialog(
    thread: ServerThread,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let current = title.clone();
    dialogs::rename_thread(title, window, cx, move |value, cx| {
        let ServerThread { server, id } = thread.clone();
        if let Some(command) = command::rename_thread(id, &current, value) {
            send_to(&workspace, server, command, cx);
        }
    });
}

pub(super) fn rename_project_dialog(
    project: ServerProject,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let current = title.clone();
    dialogs::rename_project(title, window, cx, move |value, cx| {
        let ServerProject { server, id } = project.clone();
        if let Some(change) = project::rename(id, &current, value) {
            change_project(&workspace, server, change, cx);
        }
    });
}

pub(super) fn remove_project_dialog(
    project: ServerProject,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    dialogs::remove_project(title, window, cx, move |cx| {
        let ServerProject { server, id } = project.clone();
        change_project(&workspace, server, project::remove(id), cx);
    });
}

pub(super) fn remove_server_dialog(
    key: ServerKey,
    name: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    connect::ask_remove_server(name, window, cx, move |cx| {
        // The workspace outlives its dialogs. Removing the server on screen
        // closes the panels, so it asks first about their edits not saved.
        let key = key.clone();
        let _ = workspace.update(cx, |this, cx| {
            let unsaved = if this.servers().is_active(&key) {
                this.state.unsaved_shown()
            } else {
                Vec::new()
            };
            this.ask_unsaved(
                unsaved,
                move |this, cx| connect::remove_server(this, &key, cx),
                cx,
            );
        });
    });
}

fn send_to(workspace: &WeakEntity<Workspace>, server: ServerKey, command: Command, cx: &mut App) {
    // The workspace outlives its dialogs.
    let _ = workspace.update(cx, |this, cx| this.send_to(server, command, cx));
}

fn change_project(
    workspace: &WeakEntity<Workspace>,
    server: ServerKey,
    change: ProjectMutation,
    cx: &mut App,
) {
    let change = Box::new(change);
    let _ = workspace.update(cx, |this, cx| {
        this.take(Input::ChangeProject { server, change }, cx)
    });
}

pub(super) fn delete_dialog(
    thread: ServerThread,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    dialogs::delete_thread(title, window, cx, move |cx| {
        let ServerThread { server, id } = thread.clone();
        send_to(&workspace, server, command::delete_thread(id), cx);
    });
}
