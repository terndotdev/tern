//! The Source Control settings section, which `tern-git-view` draws, over
//! the active server's settings and providers as the workspace keeps them.

use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription, Window};
use tern_backend::Backend;
use tern_git_view::source_control::{Host, SourceControlView};
use tern_protocol::server::{ServerProvider, ServerSettings};
use tern_providers_view::content::{self, Content};

use crate::workspace::{ServerSettingsShown, source_control_backend};

pub(super) use tern_git_view::source_control::text;

/// The section on the active server.
pub(super) fn view(
    content: Entity<Content>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<SourceControlView> {
    let host = Rc::new(WorkspaceHost { content });
    cx.new(|cx| SourceControlView::new(host, window, cx))
}

/// The section's way to the workspace's active server.
struct WorkspaceHost {
    content: Entity<Content>,
}

impl Host for WorkspaceHost {
    fn backend(&self, cx: &App) -> Option<(String, Backend)> {
        source_control_backend(cx).map(|(key, backend)| (key.origin().to_owned(), backend))
    }

    fn settings<'a>(&self, cx: &'a App) -> Option<&'a ServerSettings> {
        cx.try_global::<ServerSettingsShown>()?.0.as_ref()
    }

    fn providers<'a>(&self, cx: &'a App) -> Option<&'a [ServerProvider]> {
        content::listed(&self.content, cx)
    }

    fn observe(&self, cx: &mut Context<SourceControlView>) -> Vec<Subscription> {
        vec![
            cx.observe_global::<ServerSettingsShown>(|_, cx| cx.notify()),
            content::on_providers(&self.content, cx, |_, cx| cx.notify()),
        ]
    }
}
