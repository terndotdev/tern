//! The New threads settings section, which `tern-providers-view` draws, over
//! the active server and its projects as the workspace keeps them.

use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription};
use tern_backend::Backend;
use tern_connections::servers::{ServerKey, ServerProject};
use tern_protocol::shell::ProjectShell;
use tern_providers_view::content::Content;
use tern_providers_view::new_thread_defaults::{ActiveServer, Host, NewThreadsView, Project};

use crate::workspace::{self, ServerSettingsShown};

pub(crate) use tern_providers_view::new_thread_defaults::text;

/// The section on the active server.
pub(super) fn view(content: &Entity<Content>, cx: &mut App) -> Entity<NewThreadsView> {
    cx.new(|cx| NewThreadsView::new(Rc::new(WorkspaceHost), content, cx))
}

/// `project` as the section names it: by its server's origin.
pub(super) fn project(project: ServerProject) -> Project {
    Project {
        server: project.server.0,
        id: project.id,
    }
}

/// The section's way to the workspace's active server.
struct WorkspaceHost;

impl Host for WorkspaceHost {
    fn server<'a>(&self, cx: &'a App) -> Option<ActiveServer<'a>> {
        let (key, config, models) = workspace::new_thread_settings(cx)?;
        Some(ActiveServer {
            origin: key.origin(),
            label: key.label(),
            config,
            models,
        })
    }

    fn project<'a>(&self, project: &Project, cx: &'a App) -> Option<&'a ProjectShell> {
        let project = ServerProject::new(ServerKey(project.server.clone()), project.id.clone());
        workspace::project_thread_settings(&project, cx)
    }

    fn backend(&self, cx: &App) -> Option<(String, Backend)> {
        workspace::source_control_backend(cx).map(|(key, backend)| (key.0, backend))
    }

    fn observe(&self, cx: &mut Context<NewThreadsView>) -> Vec<Subscription> {
        vec![cx.observe_global::<ServerSettingsShown>(|this, cx| this.sync_server(cx))]
    }
}
