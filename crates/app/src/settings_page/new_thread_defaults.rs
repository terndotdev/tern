//! The New threads settings section, which `tern-providers-view` draws, over
//! the active server and its projects as the workspace keeps them.

use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription};
use tern_backend::Backend;
use tern_connections::servers::ServerProject;
use tern_protocol::shell::ProjectShell;
use tern_providers_view::content::Content;
use tern_providers_view::new_thread_defaults::{ActiveServer, Host, NewThreadsView, Project};

use super::given::{Changed, Given, Way};

pub(crate) use tern_providers_view::new_thread_defaults::text;

/// The section on the active server.
pub(super) fn view(
    given: &Entity<Given>,
    content: &Entity<Content>,
    cx: &mut App,
) -> Entity<NewThreadsView> {
    let way = Rc::new(Way(given.clone()));
    cx.new(|cx| NewThreadsView::new(way, content, cx))
}

/// `project` as the section names it: by its server's origin.
pub(super) fn project(project: ServerProject) -> Project {
    Project {
        server: project.server.0,
        id: project.id,
    }
}

impl Host for Way {
    fn server<'a>(&self, cx: &'a App) -> Option<ActiveServer<'a>> {
        let (server, offers) = self.given(cx).offers()?;
        Some(ActiveServer {
            origin: server.origin(),
            label: server.label(),
            config: &offers.config,
            models: &offers.models,
        })
    }

    fn project<'a>(&self, project: &Project, cx: &'a App) -> Option<&'a ProjectShell> {
        self.given(cx).project(&project.server, &project.id)
    }

    fn backend(&self, cx: &App) -> Option<(String, Backend)> {
        self.backend(cx)
    }

    fn observe(&self, cx: &mut Context<NewThreadsView>) -> Vec<Subscription> {
        vec![cx.subscribe(&self.0, |this, _, _: &Changed, cx| this.sync_server(cx))]
    }
}
