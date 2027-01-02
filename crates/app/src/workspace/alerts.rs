//! Tells the user of what a server's threads, its coordinators' workers, its
//! workflow runs and the agents of their steps came to: which alert is about
//! what, where the user is as it bears on it, and what a click on one opens
//! (`docs/notifications.md`).
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use tern_notifications::About;
use tern_notifications::present::Focus;
use tern_notifications::workflows::News;

use super::*;
use crate::state::{Tell, alert_key};

#[cfg(test)]
mod tests;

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
    /// An explicit notification click counts even when the compositor
    /// can't raise the window. A rejected or cancelled open never gets here.
    pub(super) fn opened_alert(&self, cx: &mut Context<Self>) {
        if self.state.is_open(Layer::Usage) {
            // A desktop action can arrive while Usage covers the window.
            let (window, workspace, selected) = (
                self.door.window(),
                cx.weak_entity(),
                self.state.thread_key(),
            );
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    workspace.update(cx, |this, cx| {
                        if this.state.thread_key() == selected {
                            this.close_usage(window, cx);
                            dismiss(&this.state.alerts_on_screen(), cx);
                        }
                    })
                });
            });
        } else {
            dismiss(&self.state.alerts_on_screen(), cx);
        }
        cx.notify();
    }

    /// Shows what a server has to tell, as the settings say, and puts away the alerts of what
    /// no longer needs the user.
    pub(super) fn tell(&self, tell: &Tell, cx: &mut App) {
        let Tell {
            server,
            news: News { settled, alerts },
            on_screen,
        } = tell;
        let key = |about: &About| alert_key(server, about);
        let settled = settled.iter();
        let settled: Vec<_> = settled
            .map(|about| DismissToasts::Alert(key(about)))
            .collect();
        dismiss(&settled, cx);
        if alerts.is_empty() {
            return;
        }
        let (app_in_front, active) = (notify::app_in_front(cx), self.state.window_active());
        let focus = |about: &About| Focus::of(app_in_front, active, on_screen.contains(about));
        notify::show(alerts, key, focus, cx);
        // The start screen that tern is held to has nowhere for one to lead.
        if self.state.lock_reason().is_none() {
            let pages = self.all_views().flat_map(|views| &views.previews);
            let passing: Vec<_> = pages
                .flat_map(|(_, page, _)| page.read(cx).popup_windows())
                .collect();
            let over_page = self.state.is_open(Layer::Usage);
            toast::show(alerts, key, focus, over_page, &passing, cx);
        }
    }

    /// Opens `run` on its server, if that still has it, and says whether it
    /// does.
    pub(super) fn open_notified_run(&mut self, run: ServerRun, cx: &mut Context<Self>) -> bool {
        let server = self.servers().get(&run.server);
        let listed = server.is_some_and(|server| server.workflows().run(&run.id).is_some());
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
                    let runs = this.state.workflows();
                    let lists = runs.is_some_and(|runs| runs.run(&run.id).is_some());
                    if lists && this.servers().is_active(&run.server) {
                        this.open_workflow_run(run.id, window, cx);
                        this.opened_alert(cx);
                    }
                })
            });
        });
    }
}
