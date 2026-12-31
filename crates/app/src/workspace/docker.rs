//! The Docker tab: shown only for a server on this Mac, whose containers the
//! local `docker` CLI sees. Which folders have their compose project marked in it, the
//! state says.

use tern_core::panel::{PanelTab, ToolTab};

use super::*;
use crate::state::{DockerId, ShownDocker};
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
        self.open_tab(self.panel().slot(), tab, cx);
    }

    /// Keeps what draws the containers for as long as the state has them followed.
    pub(super) fn keep_docker(&mut self, open: Option<DockerId>, cx: &mut Context<Self>) {
        let docker = &mut self.stage.panels.docker;
        docker.take_if(|(id, _)| Some(*id) != open);
        if let Some(id) = open.filter(|_| docker.is_none()) {
            *docker = Some((id, cx.new(Self::new_docker_panel)));
        }
    }

    /// What draws the containers of this computer's engine. In a test it is a fake one, so
    /// that none comes to the engine of whoever runs it.
    fn new_docker_panel(cx: &mut Context<DockerPanel>) -> DockerPanel {
        #[cfg(not(test))]
        return DockerPanel::new(cx);
        #[cfg(test)]
        DockerPanel::on(None, tern_docker::testing::runtime(), cx)
    }

    pub(super) fn docker_panel(&self) -> Option<&Entity<DockerPanel>> {
        self.stage.panels.docker.as_ref().map(|(_, panel)| panel)
    }

    /// Tells what draws the containers which folders have their compose project marked.
    pub(super) fn show_docker(&self, shown: Option<&ShownDocker>, cx: &mut Context<Self>) {
        if let (Some(shown), Some(panel)) = (shown, self.docker_panel()) {
            let folders = shown.folders.clone();
            panel.update(cx, |panel, cx| panel.set_folders(folders, cx));
        }
    }
}
