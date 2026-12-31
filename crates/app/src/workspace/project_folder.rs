//! Changing the folder of a project the user moved: opening its dialog, and what the window keeps
//! of the project by its folder, moved along once a server says that it changed, whoever changed
//! it.
//!
//! What fails because the folder is not there says so with a button that changes it, where the user
//! did it: a turn and a new thread above the composer, a terminal and the Files tab in their own
//! place, and in the sidebar's footer what is of no conversation on screen, such as a new thread
//! the user left before the server refused it.

use tern_connections_view::folder_change::Project;
use tern_core::panel::PanelTab;
use tern_core::paths;

use super::files::FilesTab;
use super::*;
use crate::state::TabChange;

impl Workspace {
    /// Asks where the folder of `project` is now, once the update that asks is done.
    pub(super) fn change_project_folder(
        &mut self,
        project: ServerProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What says that the folder is missing stays until it is there.
        let failure = self.state.failure();
        if failure.is_some_and(|failure| failure.without_folder.is_none()) {
            self.forget_failure(cx);
        }
        let (Some(server), Some(run)) = (
            self.servers().get(&project.server),
            self.run(&project.server),
        ) else {
            return;
        };
        let shown = server.shell().projects.iter();
        let mut shown = shown.filter(|shown| shown.id == project.id);
        let Some(shown) = shown.next() else {
            return;
        };
        let asked = Project {
            backend: run.backend.clone(),
            picker: folders::picker(project.server.origin()),
            supported: server
                .config()
                .is_some_and(ServerConfig::supports_project_folder_change),
            id: shown.id.clone(),
            title: shown.title.clone().into(),
            folder: shown.workspace_root.clone().into(),
        };
        window.defer(cx, move |window, cx| folder_change::open(asked, window, cx));
    }

    /// [`Self::change_project_folder`] for the project of the thread on screen, or the one a new
    /// thread starts in.
    pub(super) fn change_shown_project_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let thread = self.selected_thread();
        let project = thread
            .map(|thread| thread.project_id.clone())
            .or_else(|| self.state.draft().cloned());
        let server = self.servers().active_key().cloned();
        if let (Some(server), Some(project)) = (server, project) {
            self.change_project_folder(ServerProject::new(server, project), window, cx);
        }
    }

    /// The project of `server` whose folder is `folder`, which is not that of threads without a
    /// project: only a project can be pointed at another one.
    pub(super) fn project_in(&self, server: &ServerKey, folder: &str) -> Option<ServerProject> {
        let on = self.servers().get(server)?;
        let mut projects = on.shell().projects.iter();
        let project = projects
            .find(|project| project.workspace_root == folder && !on.is_no_project(project))?;
        Some(ServerProject::new(server.clone(), project.id.clone()))
    }

    /// Says that a thread could not start since the folder of `project` is not there: above the
    /// composer in `view`, or in the footer when there is none or the user does not read it there.
    /// Tells whether the project is one that has a folder to change.
    pub(super) fn say_missing_folder(
        &mut self,
        view: Option<Entity<ThreadView>>,
        project: ServerProject,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(server) = self.servers().get(&project.server) else {
            return false;
        };
        let mut projects = server.shell().projects.iter();
        let shown = projects.find(|shown| shown.id == project.id && !server.is_no_project(shown));
        let Some(folder) = shown.map(|shown| shown.workspace_root.clone()) else {
            return false;
        };
        let active = self.servers().is_active(&project.server);
        if let Some(view) = view.filter(|view| active && self.says_failures(view, cx)) {
            view.update(cx, |view, cx| view.say_missing_folder(folder, cx));
            return true;
        }
        let server = (!active)
            .then(|| self.server_name(&project.server))
            .flatten();
        let failure = Failure {
            attempt: Attempt::Message,
            reason: String::new(),
            server,
            without_folder: Some(project),
        };
        self.fail(failure, cx);
        true
    }

    /// Takes in that the projects `moved` of the server at `from` are in another folder now.
    pub(super) fn follow_project_folders(
        &mut self,
        from: &ServerKey,
        moved: Vec<ProjectMoved>,
        cx: &mut Context<Self>,
    ) {
        if !moved.is_empty() {
            self.follow_terminal_folders(from, cx);
        }
        for ProjectMoved { old, new, .. } in moved {
            prefs::move_project_folder(from.origin(), &old, &new, cx);
            if self.servers().is_active(from) {
                for view in [&self.stage.conversations.main, &self.side_view] {
                    view.update(cx, |view, cx| view.follow_folder(&old, &new, cx));
                }
                self.close_files_in(&old, cx);
            }
        }
    }

    /// Closes the files open from `folder`, in every thread's panel, since they are not there any
    /// more. One with edits that are not saved stays, so they are not lost. A Files tab that shows
    /// such a file becomes a tab of the file alone, as the tab lets go of its file once its tree is
    /// of another folder.
    fn close_files_in(&mut self, folder: &str, cx: &mut Context<Self>) {
        let edited: Vec<String> = self
            .all_open_files()
            .filter(|file| self.file_pending(file.save_target()))
            .map(|file| file.path().to_string())
            .filter(|path| paths::is_inside(path, folder))
            .collect();
        let is_edited = |path: &str| edited.iter().any(|edited| edited == path);
        let gone = |path: &str| paths::is_inside(path, folder) && !is_edited(path);
        let mut changes = Vec::new();
        for (_, panel) in self.state.panels() {
            let slot = panel.slot();
            let tabs = panel.tabs().tabs().iter();
            let closed = tabs.filter(|tab| matches!(tab, PanelTab::File(path) if gone(path)));
            changes.extend(closed.map(|tab| (slot, TabChange::Close(tab.clone()))));

            let views = self.stage.panels.views_mut(slot);
            views.files.retain(|path, _| !gone(path));
            let shows_edited = |tab: &mut FilesTab| {
                let file = tab.preview.as_ref();
                file.is_some_and(|file| is_edited(&file.path()))
            };
            for tab in views.files_tabs.extract_if(.., shows_edited) {
                let Some(file) = tab.preview else { continue };
                let path = file.path().to_string();
                let alone = TabChange::Replace {
                    old: PanelTab::Files(tab.id),
                    new: PanelTab::File(path.clone()),
                };
                changes.push((slot, alone));
                // One text whichever tab it is typed in, so the one already there will do.
                views.files.entry(path).or_insert(file);
            }
        }
        for (slot, change) in changes {
            self.change_tabs(slot, change, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
