//! What the dialogs that rename and remove threads, projects and servers send
//! once the user answers. The dialogs are `tern_sidebar_view::dialogs`'s and
//! `tern_connections_view::connect`'s.

use tern_connections_view::connect;
use tern_sidebar_view::dialogs;

use super::*;

pub(super) fn rename_thread_dialog(
    thread: ThreadId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let current = title.clone();
    dialogs::rename_thread(title, window, cx, move |value, cx| {
        if let Some(command) = command::rename_thread(thread.clone(), &current, value) {
            dispatch(&workspace, command, cx);
        }
    });
}

pub(super) fn rename_project_dialog(
    id: ProjectId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let current = title.clone();
    dialogs::rename_project(title, window, cx, move |value, cx| {
        if let Some(mutation) = project::rename(id.clone(), &current, value) {
            mutate(&workspace, mutation, cx);
        }
    });
}

pub(super) fn remove_project_dialog(
    id: ProjectId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    dialogs::remove_project(title, window, cx, move |cx| {
        mutate(&workspace, project::remove(id.clone()), cx);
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

/// Sends a project change through the workspace's backend.
pub(super) fn mutate(workspace: &WeakEntity<Workspace>, mutation: ProjectMutation, cx: &mut App) {
    let _ = workspace.update(cx, |workspace, _| {
        if let Some(backend) = workspace.backend() {
            backend.mutate_project(mutation);
        }
    });
}

pub(super) fn delete_dialog(
    thread: ThreadId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    dialogs::delete_thread(title, window, cx, move |cx| {
        dispatch(&workspace, command::delete_thread(thread.clone()), cx);
    });
}
