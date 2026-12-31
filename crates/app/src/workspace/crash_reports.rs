//! What a crash report says of the window, and the notice of one above the
//! sidebar's footer.

use tern_crash_reports::{Page, Screen};
use tern_sidebar_view::footer::Shown;

use super::*;

impl Workspace {
    /// The window as a crash report describes it: what kind of page shows and
    /// how much is open, without a name of anything.
    pub(crate) fn screen(&self) -> Screen {
        let page = match self.shown() {
            _ if self.state.is_open(Layer::Usage) => Page::Usage,
            Shown::Thread
                if self.state.selected().is_some() && self.state.lock_reason().is_none() =>
            {
                Page::Conversation
            }
            Shown::Thread => Page::NoThread,
            Shown::Archive => Page::Archive,
            Shown::PullRequests => Page::PullRequests,
            Shown::Issues => Page::Issues,
            Shown::Workflows => Page::Workflows,
            Shown::Settings => Page::Settings,
        };
        let shells = self.servers().iter().map(|(_, server)| server.shell());
        let panels = self.state.panels().map(|(_, panel)| panel);
        Screen {
            page,
            thread: self.state.selected().map(|thread| thread.0.clone()),
            threads: shells.map(|shell| shell.threads.len()).sum(),
            tabs: panels.map(|panel| panel.tabs().tabs().len()).sum(),
        }
    }

    /// The notices above the sidebar's footer. They open pages and dialogs, so
    /// they wait while tern is held to its start screen.
    pub(super) fn sidebar_notices(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.state.lock_reason().is_some() {
            return None;
        }
        let notices = [
            tern_crash_reports_view::notice(cx),
            self.pressure_banner(cx).map(IntoElement::into_any_element),
        ];
        notices.iter().any(Option::is_some).then(|| {
            v_flex()
                .children(notices.into_iter().flatten())
                .into_any_element()
        })
    }
}
