//! Changing the folder of a project the user moved: opening its dialog, and what the window keeps
//! of the project by its folder, moved along once a server says that it changed, whoever changed
//! it.

use tern_connections_view::folder_change::{self, Project};
use tern_core::panel::PanelTab;
use tern_core::paths;

use super::*;

impl Workspace {
    /// Asks where the folder of `project` is now, once the update that asks is done.
    pub(super) fn change_project_folder(
        &mut self,
        project: ServerProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        let Some(server) = self.servers.get(&project.server) else {
            return;
        };
        let shown = server.shell.projects.iter();
        let mut shown = shown.filter(|shown| shown.id == project.id);
        let Some(shown) = shown.next() else {
            return;
        };
        let asked = Project {
            backend: server.backend.clone(),
            picker: folders::picker(project.server.origin()),
            supported: server
                .config
                .as_ref()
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
            .or_else(|| self.draft.clone());
        let server = self.servers.active_key().cloned();
        if let (Some(server), Some(project)) = (server, project) {
            self.change_project_folder(ServerProject::new(server, project), window, cx);
        }
    }

    /// Whether `folder` is the folder of one of the active server's projects, rather than a
    /// thread's own.
    pub(super) fn is_project_folder(&self, folder: &str) -> bool {
        let mut projects = self.shell().projects.iter();
        projects
            .any(|project| project.workspace_root == folder && !self.is_no_project_here(project))
    }

    /// Takes in that the projects at `from` may have moved: `before` has the folder each had.
    pub(super) fn follow_project_folders(
        &mut self,
        from: &ServerKey,
        before: Vec<(ProjectId, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get(from) else {
            return;
        };
        let moved: Vec<(String, String)> = before
            .into_iter()
            .filter_map(|(id, old)| {
                let mut projects = server.shell.projects.iter();
                let new = &projects.find(|project| project.id == id)?.workspace_root;
                (*new != old).then(|| (old, new.clone()))
            })
            .collect();
        for (old, new) in moved {
            prefs::move_project_folder(from.origin(), &old, &new, cx);
            if self.servers.is_active(from) {
                self.close_files_in(&old, cx);
            }
        }
    }

    /// Closes the files open from `folder`, in every thread's panel, since they are not there any
    /// more. One with edits that are not saved stays, so they are not lost.
    fn close_files_in(&mut self, folder: &str, cx: &mut Context<Self>) {
        let pending: Vec<String> = self
            .all_open_files()
            .filter(|file| self.file_pending(file.save_target()))
            .map(|file| file.path().to_string())
            .collect();
        for panel in std::iter::once(&mut self.panel).chain(self.panels.away_mut()) {
            let gone = |path: &str| {
                paths::is_inside(path, folder) && !pending.iter().any(|kept| kept == path)
            };
            panel.tabs.close_where(|tab| match tab {
                PanelTab::File(path) => gone(path),
                _ => false,
            });
            panel.files.retain(|path, _| !gone(path));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
