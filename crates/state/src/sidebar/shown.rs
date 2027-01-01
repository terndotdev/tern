//! What the menus of the sidebar are about, which is asked for as one opens.

use jiff::Timestamp;
use tern_connections::folders::{self, Picker};
use tern_connections::servers::ServerKey;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ProjectShell;
use tern_protocol::thread_links::ThreadLink;
use tern_sidebar::menus::{self, ProjectMenu, ThreadMenu};

use super::super::{Server, State};

impl State {
    /// What the menu of a thread is about, at `time`. The conversation that is open knows
    /// how its provider calls it, which is not in here.
    pub fn thread_menu(
        &self,
        server: &ServerKey,
        thread: &ThreadId,
        time: Timestamp,
    ) -> Option<ThreadMenu> {
        let followed = self.servers.get(server)?;
        let mut threads = followed.shell().threads.iter();
        let row = threads.find(|row| row.id == *thread)?;
        let asked = self.servers.is_active(server) && self.asks_title(thread);
        let environment = followed.config().and_then(|config| {
            let environment = config.environment.as_ref()?;
            Some(environment.environment_id.clone())
        });
        Some(ThreadMenu {
            id: row.id.clone(),
            title: row.title.clone(),
            offers: menus::offers(followed.shell(), row, time),
            regenerating: row.title_regeneration.is_some() || asked,
            link: ThreadLink {
                environment,
                thread: row.id.clone(),
            },
            session: None,
            local: is_on_this_computer(server),
        })
    }

    /// What the menu of a project is about.
    pub fn project_menu(
        &self,
        server: &ServerKey,
        project: &ProjectId,
    ) -> Option<ProjectMenu<ServerKey>> {
        let followed = self.servers.get(server)?;
        let project = followed.project(project)?;
        Some(ProjectMenu {
            server: server.clone(),
            id: project.id.clone(),
            title: project.title.clone(),
            folder: project.workspace_root.clone(),
            local: is_on_this_computer(server),
            movable: !followed.is_no_project(project),
        })
    }
}

/// Whether the folders that the server names open here.
pub(in super::super) fn is_on_this_computer(server: &ServerKey) -> bool {
    folders::picker(server.origin()) == Picker::Finder
}

impl Server {
    pub fn project(&self, id: &ProjectId) -> Option<&ProjectShell> {
        let mut projects = self.shell().projects.iter();
        projects.find(|project| project.id == *id)
    }
}
