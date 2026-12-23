//! Tells the user of what a server's threads and workflow runs came to: which
//! alert is about what, and where the user is as it bears on it
//! (`docs/notifications.md`).

use tern_connections::servers::ServerRun;
use tern_notifications::present::Focus;
use tern_notifications::{About, Alert};
use tern_notifications_view::notify;

use super::*;

/// Names what an alert of `server` is about among every server's.
fn key(server: &ServerKey, about: &About) -> String {
    match about {
        About::Thread(thread) => ServerThread::new(server.clone(), thread.clone()).key(),
        About::Run(run, need) => ServerRun::new(server.clone(), run.clone()).need_key(&need.key()),
    }
}

impl Workspace {
    /// Shows `alerts` of the server at `from`, as the settings and where the
    /// user is say.
    pub(super) fn tell(&self, from: &ServerKey, alerts: &[Alert], cx: &mut App) {
        let key = |about: &About| key(from, about);
        let focus = self.focus_on(self.servers.is_active(from), cx);
        notify::show(alerts, key, &focus, cx);
        toast::show(alerts, key, focus, self.usage.is_some(), cx);
    }

    /// Where the user is as it bears on a thread of a server, the active one
    /// when `active`: a notification's sound and banner follow it. Any window
    /// of tern in front, not only this one, means the user is in tern.
    fn focus_on(&self, active: bool, cx: &App) -> impl Fn(&About) -> Focus + use<> {
        let app_in_front = notify::app_in_front(cx);
        let window_active = self.window_active;
        // The thread on screen: not one behind the settings, a page or a new
        // thread's draft.
        let on_screen =
            (active && self.settings.is_none() && !self.page_shows() && self.draft.is_none())
                .then(|| self.selected.clone())
                .flatten();
        move |about| {
            let shown = match about {
                About::Thread(thread) => on_screen.as_ref() == Some(thread),
                // No page shows a run yet (#1182).
                About::Run(..) => false,
            };
            Focus::of(app_in_front, window_active, shown)
        }
    }
}
