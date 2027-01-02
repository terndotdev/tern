//! What a row of the sidebar shows, and what its menu is about, which is asked for as the
//! row is drawn and the menu opens.

use jiff::Timestamp;
use tern_connections::folders::{self, Picker};
use tern_connections::servers::{ServerKey, ServerThread};
use tern_notifications::badge::Badge;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ProjectShell;
use tern_protocol::thread_links::ThreadLink;
use tern_sidebar::hover_card;
use tern_sidebar::menus::{self, ProjectMenu, ThreadMenu};
use tern_sidebar::shown::{AroundThread, ShownThread};
use tern_thread_panel::performance::weighing_on;

use super::super::{Server, State};

impl State {
    /// What the card of `thread` shows, `grouped` under the name of its project or not.
    pub fn sidebar_card(
        &self,
        server: &ServerKey,
        thread: &ThreadId,
        grouped: bool,
    ) -> Option<ShownThread> {
        let on_screen = self.servers.is_active(server);
        let followed = self.servers.get(server)?;
        let thread = followed.thread(thread)?;
        let project = followed.project(&thread.project_id);
        let config = followed.config();
        let pressure = self.pressure().filter(|_| on_screen);
        let alert = ServerThread::new(server.clone(), thread.id.clone()).key();
        let around = AroundThread {
            thread,
            project,
            no_project: project.is_some_and(|project| followed.is_no_project(project)),
            settings: &self.sidebar_prefs().settings,
            grouped,
            machine: self.server_name(server).unwrap_or_default(),
            checkout: self.checkout_on(server, thread),
            driver: config.and_then(|config| hover_card::driver(thread, &config.providers)),
            pressure: pressure.and_then(|pressure| weighing_on(pressure, &thread.id)),
            selected: on_screen && self.is_shown_selected(&thread.id),
            unseen: self.unseen_alerts().contains(&alert),
        };
        Some(around.shown())
    }

    /// What has an alert that the user has not seen, by its key.
    pub fn unseen_alerts(&self) -> &Badge {
        self.window.unseen()
    }

    /// Whether the sidebar shows `thread` of the server on screen as selected: what is open,
    /// or all that are picked. While the window is locked its start screen shows instead.
    fn is_shown_selected(&self, thread: &ThreadId) -> bool {
        if self.lock_reason().is_some() {
            false
        } else if self.picked().is_empty() {
            self.selected() == Some(thread)
        } else {
            self.picked().contains(thread)
        }
    }

    /// What the menu of a thread is about, at `time`. The conversation that is open knows
    /// how its provider calls it, which is not in here.
    pub fn thread_menu(
        &self,
        server: &ServerKey,
        thread: &ThreadId,
        time: Timestamp,
    ) -> Option<ThreadMenu> {
        let followed = self.servers.get(server)?;
        let row = followed.thread(thread)?;
        let asked = self.servers.is_active(server) && self.asks_title(thread);
        let environment = followed.config().and_then(|config| {
            let environment = config.environment.as_ref()?;
            Some(environment.environment_id.clone())
        });
        let turn_into_project = (followed.supports_turn_into_project()
            && followed.is_without_project(row)
            && row.worktree_path.is_some())
        .then(|| !row.status.is_live() && row.pending_runtime_request.is_none());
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
            turn_into_project,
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
