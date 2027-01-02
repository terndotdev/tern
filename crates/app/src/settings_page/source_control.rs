//! The Source Control settings section, which `tern-git-view` draws, over
//! the active server's settings and providers as the workspace keeps them.

use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription, Window};
use tern_backend::Backend;
use tern_git_view::source_control::{Host, SourceControlView};
use tern_protocol::server::{ServerProvider, ServerSettings};
use tern_providers_view::content::{self, Content};

use super::given::{Given, Way};

pub(super) use tern_git_view::source_control::text;

/// The section on the active server.
pub(super) fn view(
    given: Entity<Given>,
    content: Entity<Content>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<SourceControlView> {
    let host = Rc::new(ServerHost {
        way: Way(given),
        content,
    });
    cx.new(|cx| SourceControlView::new(host, window, cx))
}

/// The section's way to the server on screen and its providers.
struct ServerHost {
    way: Way,
    content: Entity<Content>,
}

impl Host for ServerHost {
    fn backend(&self, cx: &App) -> Option<(String, Backend)> {
        self.way.backend(cx)
    }

    fn settings<'a>(&self, cx: &'a App) -> Option<&'a ServerSettings> {
        self.way.given(cx).settings()
    }

    fn providers<'a>(&self, cx: &'a App) -> Option<&'a [ServerProvider]> {
        content::listed(&self.content, cx)
    }

    fn observe(&self, cx: &mut Context<SourceControlView>) -> Vec<Subscription> {
        vec![
            self.way.draws(cx),
            content::on_providers(&self.content, cx, |_, cx| cx.notify()),
        ]
    }
}
