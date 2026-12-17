//! The Source Control settings section, which `tern-git-view` draws, over
//! the active server's settings and providers as the workspace keeps them.

use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription, Window};
use tern_backend::Backend;
use tern_git_view::source_control::{Host, SourceControlView};
use tern_protocol::server::{ServerProvider, ServerSettings};
use tern_providers_view::host::ProvidersShown;

use crate::workspace::{ServerSettingsShown, source_control_backend};

pub(super) use tern_git_view::source_control::text;

/// The section on the active server.
pub(super) fn view(window: &mut Window, cx: &mut App) -> Entity<SourceControlView> {
    cx.new(|cx| SourceControlView::new(Rc::new(WorkspaceHost), window, cx))
}

/// The section's way to the workspace's active server.
struct WorkspaceHost;

impl Host for WorkspaceHost {
    fn backend(&self, cx: &App) -> Option<(String, Backend)> {
        source_control_backend(cx).map(|(key, backend)| (key.origin().to_owned(), backend))
    }

    fn settings<'a>(&self, cx: &'a App) -> Option<&'a ServerSettings> {
        cx.try_global::<ServerSettingsShown>()?.0.as_ref()
    }

    fn providers<'a>(&self, cx: &'a App) -> Option<&'a [ServerProvider]> {
        cx.try_global::<ProvidersShown>()?
            .0
            .as_ref()?
            .providers
            .as_deref()
    }

    fn observe(&self, cx: &mut Context<SourceControlView>) -> Vec<Subscription> {
        vec![
            cx.observe_global::<ServerSettingsShown>(|_, cx| cx.notify()),
            cx.observe_global::<ProvidersShown>(|_, cx| cx.notify()),
        ]
    }
}
