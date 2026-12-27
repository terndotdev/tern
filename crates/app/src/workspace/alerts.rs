//! Tells the user of what a server's threads, its coordinators' workers and its
//! workflow runs came to: which alert is about what, where the user is as it
//! bears on it, which alerts they saw, and what a click on one opens
//! (`docs/notifications.md`).

use std::collections::HashSet;
use std::time::Duration;

use tern_notifications::present::Focus;
use tern_notifications::workflows::News;
use tern_notifications::{About, Alert};
use tern_notifications_view::notify;
use tern_scheduled::coordination::Graph;
use tern_scheduled::workflows::Filter;

use super::*;

#[cfg(test)]
mod tests;

/// How long the window is in front before the user has seen what it shows. A
/// click on a notification can bring it forward a moment before it opens what
/// the notification is about, and what showed until then went unseen.
const SEEN_AFTER: Duration = Duration::from_millis(300);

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

    /// Tells of the threads of the server at `from` that finished or came to
    /// need the user since the last time, and puts away the alerts of those the
    /// user has dealt with.
    pub(super) fn tell_of_threads(
        &mut self,
        from: &ServerKey,
        now: Timestamp,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let news = News {
            settled: server.notifier.dealt_with(&server.shell),
            alerts: server.notifier.observe(&server.shell, now),
        };
        // A completion it held back is due even when no thread changes.
        server.notifier_timer = server.notifier.due().map(|due| {
            let from = from.clone();
            let wait = due.duration_since(now).unsigned_abs();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                // The timer has the last word: the computer's clock may have
                // been set back meanwhile.
                let now = due.max(Timestamp::now());
                let _ = this.update(cx, |this, cx| this.tell_of_threads(&from, now, cx));
            })
        });
        self.take_news(from, &news, cx);
    }

    /// Tells of what the workflow runs of the server at `from` need of the
    /// user since the last time, and puts away the alerts of what they no
    /// longer do.
    pub(super) fn tell_of_workflows(&mut self, from: &ServerKey, cx: &mut App) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let workflows = &server.workflows;
        let waiting = workflows.has_runs().then(|| {
            let listed = workflows.list(Filter::NeedsYou).into_iter();
            listed
                .map(|listed| (listed.run, listed.questions))
                .collect()
        });
        let news = server.workflow_notifier.observe(waiting);
        self.take_news(from, &news, cx);
    }

    /// Tells of what the workers of the server's coordinators at `from` ask of
    /// the user since the last time, and puts away the alerts of those that no
    /// longer do.
    pub(super) fn tell_of_workers(&mut self, from: &ServerKey, cx: &mut App) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let news = server
            .worker_notifier
            .observe(server.coordination.threads());
        self.take_news(from, &news, cx);
    }

    fn take_news(&self, from: &ServerKey, news: &News, cx: &mut App) {
        let settled: Vec<String> = news.settled.iter().map(|about| key(from, about)).collect();
        if !settled.is_empty() {
            notify::forget(|shown| settled.iter().any(|settled| settled == shown), cx);
            for settled in settled {
                toast::forget(DismissToasts::Alert(settled), cx);
            }
        }
        self.tell(from, &news.alerts, cx);
    }

    /// Where the user is as it bears on a thread or a workflow run of a
    /// server, the active one when `active`: a notification's sound and banner
    /// follow it. Any window of tern in front, not only this one, means the
    /// user is in tern.
    fn focus_on(&self, active: bool, cx: &App) -> impl Fn(&About) -> Focus + use<> {
        let app_in_front = notify::app_in_front(cx);
        let window_active = self.window_active;
        // The thread on screen: not one behind the settings, a page or a new
        // thread's draft.
        let thread =
            (active && self.settings.is_none() && !self.page_shows() && self.draft.is_none())
                .then(|| self.selected.clone())
                .flatten();
        let page = active && self.settings.is_none() && self.usage.is_none();
        let run = page.then(|| self.shown_workflow_run()).flatten();
        // The open coordinator shows what each of its threads does and asks.
        let graph: HashSet<ThreadId> = match page.then(|| self.shown_graph()).flatten() {
            Some(graph) => graph.threads().map(|row| row.thread_id.clone()).collect(),
            None => HashSet::new(),
        };
        move |about| {
            let shown = match about {
                About::Thread(about) => thread.as_ref() == Some(about) || graph.contains(about),
                About::Run(about, _) => run.as_ref().is_some_and(|run| run.id == *about),
            };
            Focus::of(app_in_front, window_active, shown)
        }
    }

    /// What the window shows that alerts can be about, whichever window has the
    /// focus: the open thread, the open workflow run, or every thread of the
    /// open coordinator. Nothing while the settings or a page are over them.
    pub(super) fn on_screen(&self) -> Vec<DismissToasts> {
        if self.settings.is_some() || self.usage.is_some() {
            return Vec::new();
        }
        if let Some(run) = self.shown_workflow_run() {
            return vec![DismissToasts::Run(run.key())];
        }
        if let (Some(graph), Some(server)) = (self.shown_graph(), self.servers.active_key()) {
            let threads = graph.threads().map(|row| row.thread_id.clone());
            return threads
                .map(|thread| ServerThread::new(server.clone(), thread))
                .map(|thread| DismissToasts::Alert(thread.key()))
                .collect();
        }
        let thread = self.thread_key().filter(|_| self.shows_thread());
        thread
            .map(|thread| DismissToasts::Alert(thread.key()))
            .into_iter()
            .collect()
    }

    /// Whether the open thread shows, with nothing over it or in its place.
    pub(super) fn shows_thread(&self) -> bool {
        let covered = self.settings.is_some() || self.usage.is_some();
        !covered && !self.page_shows() && self.draft.is_none()
    }

    /// Takes in that the window shows `shown`. The toasts about it go. So do its
    /// notifications, with their dots and their places in the count, and the
    /// thread's server hears of the visit, but only while the user is in the
    /// window.
    pub(super) fn see(&mut self, shown: &[DismissToasts], cx: &mut Context<Self>) {
        for shown in shown {
            toast::forget(shown.clone(), cx);
        }
        if !self.window_active {
            return;
        }
        let seen = |key: &str| shown.iter().any(|shown| shown.matches(key));
        notify::forget(|key| seen(key) || self.shows_nowhere(key), cx);
        self.track_visit(cx);
    }

    /// Takes in what the window shows once the user came back to it.
    pub(super) fn see_on_return(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEEN_AFTER).await;
            // The window may have closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                let shown = this.on_screen();
                this.see(&shown, cx);
            });
        })
        .detach();
    }

    /// Whether nothing in tern lists what the alert of `key` is about: a run,
    /// or a worker the thread lists leave out, of a server whose workflows are
    /// off. Only its notification led there, so the alert goes once the user is
    /// back, or it would count for good.
    fn shows_nowhere(&self, key: &str) -> bool {
        let server = match (ServerRun::from_key(key), ServerThread::from_key(key)) {
            (Some(run), _) => run.server,
            (None, Some(thread)) => {
                let shell = self.servers.get(&thread.server).map(|server| &server.shell);
                let mut rows = shell.into_iter().flat_map(|shell| &shell.threads);
                if rows.any(|row| row.id == thread.id) {
                    return false;
                }
                thread.server
            }
            (None, None) => return false,
        };
        let config = self.servers.get(&server);
        let config = config.and_then(|server| server.config.as_ref());
        !config.is_some_and(|config| config.settings.workflows_enabled)
    }

    /// The run that is open on the Workflows page, while that shows.
    pub(super) fn shown_workflow_run(&self) -> Option<ServerRun> {
        self.workflows.as_ref()?;
        let open = self.servers.active()?.workflows.open_run()?;
        Some(ServerRun::new(
            self.servers.active_key()?.clone(),
            open.id().clone(),
        ))
    }

    /// The coordinator that is open on the Workflows page, while that shows.
    fn shown_graph(&self) -> Option<Graph<'_>> {
        self.workflows.as_ref()?;
        self.servers.active()?.coordination.open_graph()
    }

    /// Opens `run` on its server, if that still has it, and says whether it
    /// does.
    pub(super) fn open_notified_run(&mut self, run: ServerRun, cx: &mut Context<Self>) -> bool {
        let listed = self
            .servers
            .get(&run.server)
            .is_some_and(|server| server.workflows.run(&run.id).is_some());
        if listed {
            let server = run.server.clone();
            self.switch_server(server, move |this, cx| this.show_workflow_run(run, cx), cx);
        }
        listed
    }

    /// Shows `run` of the active server on the Workflows page, once the
    /// window is free: a click in it can lead here.
    fn show_workflow_run(&mut self, run: ServerRun, cx: &mut Context<Self>) {
        let (window, workspace) = (self.window, cx.weak_entity());
        cx.defer(move |cx| {
            // The window may have closed meanwhile.
            let _ = window.update(cx, |_, window, cx| {
                workspace.update(cx, |this, cx| {
                    if this.servers.is_active(&run.server) {
                        this.open_workflow_run(run.id, window, cx);
                    }
                })
            });
        });
    }
}
