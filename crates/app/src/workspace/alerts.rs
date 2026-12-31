//! Tells the user of what a server's threads, its coordinators' workers, its
//! workflow runs and the agents of their steps came to: which alert is about
//! what, where the user is as it bears on it, and what a click on one opens
//! (`docs/notifications.md`).
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use tern_notifications::present::Focus;
use tern_notifications::workflows::News;
use tern_notifications::{About, Alert};
use tern_notifications_view::mutes;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::shell::WorkflowOrigin;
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

/// Retire the same destinations from desktop delivery, the badge and toasts.
pub(super) fn dismiss(routes: &[DismissToasts], cx: &mut App) {
    if routes.is_empty() {
        return;
    }
    notify::forget(|key| routes.iter().any(|route| route.matches(key)), cx);
    for route in routes {
        toast::forget(route.clone(), cx);
    }
}

impl Workspace {
    pub(super) fn shows_conversation(&self) -> bool {
        self.settings.is_none()
            && self.usage.is_none()
            && !self.page_shows()
            && self.draft.is_none()
    }

    /// What a visit reveals. A run shows all its needs and a coordinator
    /// shows its workers, even the ones the thread list leaves out.
    pub(super) fn shown_alerts(&self) -> Vec<DismissToasts> {
        if self.settings.is_some() || self.usage.is_some() {
            return Vec::new();
        }
        if let Some(run) = self.shown_workflow_run() {
            return vec![DismissToasts::Run(run.key())];
        }
        if let Some(graph) = self.shown_graph()
            && let Some(server) = self.servers().active_key()
        {
            return graph
                .threads()
                .map(|row| {
                    DismissToasts::Alert(
                        ServerThread::new(server.clone(), row.thread_id.clone()).key(),
                    )
                })
                .collect();
        }
        if self.shows_conversation()
            && let Some(thread) = self.thread_key()
        {
            return vec![DismissToasts::Alert(thread.key())];
        }
        Vec::new()
    }

    /// An explicit notification click counts even when the compositor
    /// can't raise the window. A rejected or cancelled open never gets here.
    pub(super) fn opened_alert(&self, cx: &mut Context<Self>) {
        if self.usage.is_some() {
            // A desktop action can arrive while Usage covers the window.
            let (window, workspace, selected) =
                (self.door.window(), cx.weak_entity(), self.thread_key());
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    workspace.update(cx, |this, cx| {
                        if this.thread_key() == selected {
                            this.close_usage(window, cx);
                            dismiss(&this.shown_alerts(), cx);
                        }
                    })
                });
            });
        } else {
            dismiss(&self.shown_alerts(), cx);
        }
        cx.notify();
    }

    /// Shows `alerts` of the server at `from`, as the settings and where the
    /// user is say.
    pub(super) fn tell(&self, from: &ServerKey, alerts: &[Alert], cx: &mut App) {
        if alerts.is_empty() {
            return;
        }
        let key = |about: &About| key(from, about);
        let focus = self.focus_on(from, cx);
        notify::show(alerts, key, &focus, cx);
        // The start screen that tern is held to has nowhere for one to lead.
        if self.node_lock.is_none() {
            let pages = self
                .panels_by_owner()
                .flat_map(|(_, panel)| &panel.previews);
            let passing: Vec<_> = pages
                .flat_map(|(_, page, _)| page.read(cx).popup_windows())
                .collect();
            toast::show(alerts, key, focus, self.usage.is_some(), &passing, cx);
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
        let Some(server) = self.state.servers().get(from) else {
            return;
        };
        let Some(run) = self.runs.of_mut(server) else {
            return;
        };
        let news = run.old.notifier.news(server.shell(), now);
        // A completion it held back is due even when no thread changes.
        run.old.notifier_timer = run.old.notifier.due().map(|due| {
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

    /// Tells of what the workflow runs of the server at `from`, and the agents
    /// of their steps, need of the user since the last time, and puts away the
    /// alerts of what they no longer do.
    pub(super) fn tell_of_workflows(&mut self, from: &ServerKey, cx: &mut App) {
        let Some(Run { old, .. }) = self.run_mut(from) else {
            return;
        };
        let workflows = &old.workflows;
        let waiting = workflows.has_runs().then(|| {
            let listed = workflows.list(Filter::NeedsYou).into_iter();
            listed
                .map(|listed| (listed.run, listed.questions))
                .collect()
        });
        let news = old.workflow_notifier.observe(waiting);
        self.take_news(from, &news, cx);
        self.tell_of_steps(from, cx);
    }

    /// Does so for the agents of the steps alone, which the server's threads
    /// say, not its runs.
    pub(super) fn tell_of_steps(&mut self, from: &ServerKey, cx: &mut App) {
        let Some(server) = self.state.servers().get(from) else {
            return;
        };
        let Some(Run { old, .. }) = self.runs.of_mut(server) else {
            return;
        };
        let workflows = &old.workflows;
        // A run on another server is not this one's to tell of, nor to mute.
        let run = |origin: &WorkflowOrigin| {
            let environment = workflows.environment();
            let is_here = environment.is_none_or(|here| here == origin.environment_id);
            workflows.run(&origin.run_id).filter(|_| is_here)
        };
        let is_muted = |run: &WorkflowRunId| {
            mutes::is_muted(&ServerRun::new(from.clone(), run.clone()).key(), cx)
        };
        let threads = workflows.has_runs().then_some(&server.shell().threads[..]);
        let notifier = &mut old.workflow_notifier;
        let news = notifier.observe_steps(threads, run, is_muted);
        self.take_news(from, &news, cx);
    }

    /// Tells of what the workers of the server's coordinators at `from` ask of
    /// the user since the last time, and puts away the alerts of those that no
    /// longer do.
    pub(super) fn tell_of_workers(&mut self, from: &ServerKey, cx: &mut App) {
        let Some(Run { old, .. }) = self.run_mut(from) else {
            return;
        };
        let news = old.worker_notifier.observe(old.coordination.threads());
        self.take_news(from, &news, cx);
    }

    fn take_news(&self, from: &ServerKey, news: &News, cx: &mut App) {
        let settled: Vec<_> = news
            .settled
            .iter()
            .map(|about| DismissToasts::Alert(key(from, about)))
            .collect();
        dismiss(&settled, cx);
        self.tell(from, &news.alerts, cx);
    }

    /// Suppress new alerts for exactly the destinations a visit clears.
    fn focus_on<'a>(&self, from: &'a ServerKey, cx: &App) -> impl Fn(&About) -> Focus + use<'a> {
        let app_in_front = notify::app_in_front(cx);
        let window_active = self.state.window_active();
        let routes = self.shown_alerts();
        move |about| {
            let key = key(from, about);
            Focus::of(
                app_in_front,
                window_active,
                routes.iter().any(|route| route.matches(&key)),
            )
        }
    }

    /// The run that is open on the Workflows page, while that shows.
    pub(super) fn shown_workflow_run(&self) -> Option<ServerRun> {
        self.workflows.as_ref()?;
        let open = self.active_run()?.old.workflows.open_run()?;
        Some(ServerRun::new(
            self.servers().active_key()?.clone(),
            open.id().clone(),
        ))
    }

    /// The coordinator that is open on the Workflows page, while that shows.
    fn shown_graph(&self) -> Option<Graph<'_>> {
        self.workflows.as_ref()?;
        self.active_run()?.old.coordination.open_graph()
    }

    /// Opens `run` on its server, if that still has it, and says whether it
    /// does.
    pub(super) fn open_notified_run(&mut self, run: ServerRun, cx: &mut Context<Self>) -> bool {
        let listed = self
            .run(&run.server)
            .is_some_and(|its| its.old.workflows.run(&run.id).is_some());
        if listed {
            let server = run.server.clone();
            self.switch_server(server, move |this, cx| this.show_workflow_run(run, cx), cx);
        }
        listed
    }

    /// Shows `run` of the active server on the Workflows page, once the
    /// window is free: a click in it can lead here.
    fn show_workflow_run(&mut self, run: ServerRun, cx: &mut Context<Self>) {
        let (window, workspace) = (self.door.window(), cx.weak_entity());
        cx.defer(move |cx| {
            // The window may have closed meanwhile.
            let _ = window.update(cx, |_, window, cx| {
                workspace.update(cx, |this, cx| {
                    if this.servers().is_active(&run.server)
                        && this
                            .active_run()
                            .is_some_and(|its| its.old.workflows.run(&run.id).is_some())
                    {
                        this.open_workflow_run(run.id, window, cx);
                        this.opened_alert(cx);
                    }
                })
            });
        });
    }
}
