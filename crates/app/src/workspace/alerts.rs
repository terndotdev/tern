//! Tells the user of what a server's threads, its coordinators' workers and its
//! workflow runs came to: which alert is about what, where the user is as it
//! bears on it, and what a click on one opens (`docs/notifications.md`).

use std::collections::HashSet;

use tern_notifications::present::Focus;
use tern_notifications::workflows::News;
use tern_notifications::{About, Alert};
use tern_notifications_view::notify;
use tern_scheduled::coordination::Graph;
use tern_scheduled::workflows::Filter;

use super::*;

#[cfg(test)]
mod tests;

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
        // The start screen that tern is held to has nowhere for one to lead.
        if self.node_lock.is_none() {
            toast::show(alerts, key, focus, self.usage.is_some(), cx);
        }
    }

    /// Tells of the threads of the server at `from` that finished or came to
    /// need the user since the last time.
    pub(super) fn tell_of_threads(
        &mut self,
        from: &ServerKey,
        now: Timestamp,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let alerts = server.notifier.observe(&server.shell, now);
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
        self.tell(from, &alerts, cx);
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
