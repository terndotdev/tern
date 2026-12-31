//! The Docker tab, whose containers are those of this computer. All threads share what
//! draws it, which follows the engine for as long as a panel has the tab.

use tern_core::Unique;
use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::ids::ProjectId;

use super::{Panel, Server, State};

/// One following of the engine, from when a panel gets the tab until none has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockerId(Unique);

/// What the tab is given.
#[derive(Debug, PartialEq, Eq)]
pub struct ShownDocker {
    pub id: DockerId,
    /// The folders whose compose projects come first: those of the thread on screen.
    pub folders: Vec<String>,
}

impl State {
    /// Follows the engine while a panel has the tab, and no longer.
    pub(super) fn follow_docker(&mut self) {
        let tab = PanelTab::Tool(ToolTab::Docker);
        let has_tab = |panel: &Panel| panel.tabs().contains(&tab);
        let wanted = self.panels().any(|(_, panel)| has_tab(panel));
        let docker = self.on_screen.docker_mut();
        if !wanted {
            *docker = None;
        } else if docker.is_none() {
            *docker = Some(DockerId(Unique::fresh()));
        }
    }

    pub(super) fn shown_docker(&self) -> Option<ShownDocker> {
        let id = self.on_screen.docker()?;
        let folders = self.docker_folders();
        Some(ShownDocker { id, folders })
    }

    /// The thread's worktree, then its project's folder, or the folder of the project a new
    /// thread would start in.
    fn docker_folders(&self) -> Vec<String> {
        let thread = self.selected_thread();
        let worktree = thread.and_then(|thread| thread.worktree_path.clone());
        let project = self.draft().or(thread.map(|thread| &thread.project_id));
        let root = project.and_then(|project| self.compose_root(project));
        let mut folders: Vec<String> = worktree.into_iter().collect();
        folders.extend(root.filter(|root| !folders.contains(root)));
        folders
    }

    fn compose_root(&self, project: &ProjectId) -> Option<String> {
        let server: &Server = self.servers.active()?;
        let mut projects = server.shell().projects.iter();
        let project = projects.find(|listed| listed.id == *project)?;
        // The folder of the No project holds those of its other threads.
        (!server.is_no_project(project)).then(|| project.workspace_root.clone())
    }
}
