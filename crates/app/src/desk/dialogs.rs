//! What the dialogs that rename and remove threads, projects and servers send
//! once the user answers, to the server that they were opened for. The dialogs are
//! `tern_sidebar_view::dialogs`'s and `tern_connections_view::connect`'s.

use tern_connections_view::connect;
use tern_sidebar_view::dialogs;
use tern_ui::Sends;

use super::*;

impl Workspace {
    pub(super) fn rename_thread_dialog(
        &self,
        thread: ServerThread,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (current, commands) = (title.clone(), self.commands_to(thread.server, cx));
        dialogs::rename_thread(title, window, cx, move |value, cx| {
            if let Some(command) = command::rename_thread(thread.id.clone(), &current, value) {
                commands.send(command, cx);
            }
        });
    }

    pub(super) fn rename_project_dialog(
        &self,
        project: ServerProject,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (current, changes) = (title.clone(), self.project_changes(project.server, cx));
        dialogs::rename_project(title, window, cx, move |value, cx| {
            if let Some(change) = project::rename(project.id.clone(), &current, value) {
                changes.send(change, cx);
            }
        });
    }

    pub(super) fn remove_project_dialog(
        &self,
        project: ServerProject,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changes = self.project_changes(project.server, cx);
        dialogs::remove_project(title, window, cx, move |cx| {
            changes.send(project::remove(project.id.clone()), cx);
        });
    }

    pub(super) fn delete_dialog(
        &self,
        thread: ServerThread,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let commands = self.commands_to(thread.server, cx);
        dialogs::delete_thread(title, window, cx, move |cx| {
            commands.send(command::delete_thread(thread.id.clone()), cx);
        });
    }

    pub(super) fn remove_server_dialog(
        &self,
        key: ServerKey,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removes = self
            .door
            .telling(move |()| key.clone(), Self::remove_server, cx);
        connect::ask_remove_server(name, window, cx, move |cx| removes.send((), cx));
    }

    /// Removing the server on screen closes the panels, so it asks first about their edits
    /// that are not saved.
    fn remove_server(&mut self, key: ServerKey, cx: &mut Context<Self>) {
        let unsaved = if self.servers().is_active(&key) {
            self.state.unsaved_shown()
        } else {
            Vec::new()
        };
        self.ask_unsaved(
            unsaved,
            move |this, cx| connect::remove_server(this, &key, cx),
            cx,
        );
    }

    fn commands_to(&self, server: ServerKey, cx: &Context<Self>) -> Sends<Command> {
        self.door.telling(
            move |command| (server.clone(), command),
            |this, (server, command), cx| this.send_to(server, command, cx),
            cx,
        )
    }

    fn project_changes(&self, server: ServerKey, cx: &Context<Self>) -> Sends<ProjectMutation> {
        let wrap = move |change| Input::ChangeProject {
            server: server.clone(),
            change: Box::new(change),
        };
        self.door.telling(wrap, Self::take, cx)
    }
}
