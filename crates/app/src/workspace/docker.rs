//! The Docker tab: shown only for a server on this Mac, whose containers the
//! local `docker` CLI sees, with the thread's folders to put its own compose
//! project first.

use tern_core::panel::{PanelTab, ToolTab};

use super::*;
use crate::state::Slot;
use tern_docker_view::docker_panel::DockerPanel;

#[cfg(test)]
mod tests;

impl Workspace {
    /// Shows the Docker tab, or hides it when it shows. A server on another
    /// machine has its own containers, which the local CLI cannot see.
    pub(super) fn toggle_docker(&mut self, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::Docker);
        if self.panel().tabs().is_active(&tab) {
            self.close_panel_tab(&tab, cx);
            return;
        }
        if !self.on_this_mac() {
            return;
        }
        self.place_docker(self.panel().slot(), cx);
        self.sync_docker(cx);
        cx.notify();
    }

    /// Puts the Docker tab in the panel at `slot`, of a thread on a server on this Mac.
    pub(super) fn place_docker(&mut self, slot: Slot, cx: &mut Context<Self>) {
        if self.docker.is_none() {
            self.docker = Some(cx.new(Self::new_docker_panel));
        }
        self.open_tab(slot, PanelTab::Tool(ToolTab::Docker), cx);
    }

    /// What draws the containers of this computer's engine. In a test it is a fake one, so
    /// that none comes to the engine of whoever runs it.
    fn new_docker_panel(cx: &mut Context<DockerPanel>) -> DockerPanel {
        #[cfg(not(test))]
        return DockerPanel::new(cx);
        #[cfg(test)]
        DockerPanel::on(None, tern_docker::testing::runtime(), cx)
    }

    /// Tells the Docker tab, if a thread's panel has it, the folders of the
    /// thread on screen, and closes it when the server on screen is not on this Mac.
    pub(super) fn sync_docker(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.docker.clone() else {
            return;
        };
        if !self.on_this_mac() {
            self.close_panel_tab(&PanelTab::Tool(ToolTab::Docker), cx);
            return;
        }
        let folders = self.docker_folders();
        panel.update(cx, |panel, cx| panel.set_folders(folders, cx));
    }

    /// The thread's worktree, then its project's folder, or the folder of
    /// the project a new thread would start in.
    fn docker_folders(&self) -> Vec<String> {
        let project = self.state.draft().cloned().or_else(|| {
            self.selected_thread()
                .map(|thread| thread.project_id.clone())
        });
        let mut folders: Vec<String> = Vec::new();
        if let Some(worktree) = self
            .selected_thread()
            .and_then(|thread| thread.worktree_path.clone())
        {
            folders.push(worktree);
        }
        if let Some(root) = project.and_then(|id| {
            self.shell()
                .projects
                .iter()
                .find(|project| project.id == id)
                // Its folder holds those of its other threads.
                .filter(|project| !self.is_no_project_here(project))
                .map(|project| project.workspace_root.clone())
        }) && !folders.contains(&root)
        {
            folders.push(root);
        }
        folders
    }
}
