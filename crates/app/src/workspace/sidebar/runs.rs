//! The sidebar's Workflows tab: which tab is on, the active server's runs as
//! `tern_scheduled_view::workflows::sidebar` draws them, and what its rows
//! ask.

use tern_protocol::ids::WorkflowRunId;
use tern_scheduled::workflows::server;
use tern_scheduled::workflows::sidebar::{self as runs, Folds};
use tern_scheduled_view::workflows::sidebar::{self as runs_view, Host};

use super::*;

/// What the sidebar lists, and which runs in it are folded, while the window is
/// open.
#[derive(Default)]
pub(in crate::workspace) struct Tabs {
    /// The tab the user left it on.
    chosen: Tab,
    folds: Folds,
}

impl Workspace {
    /// The tab that is on. There is only one on a server that runs no
    /// workflows.
    pub(super) fn sidebar_tab(&self, cx: &App) -> Tab {
        match workflows::are_on(cx) {
            true => self.sidebar_tabs.chosen,
            false => Tab::Threads,
        }
    }

    pub(in crate::workspace) fn show_sidebar_tab(&mut self, tab: Tab) {
        self.sidebar_tabs.chosen = tab;
    }

    /// How many of the active server's runs go on. `None` while it runs no
    /// workflows.
    pub(super) fn live_runs(&self, cx: &App) -> Option<Live> {
        let server = self.servers.active().filter(|_| workflows::are_on(cx))?;
        let live = runs::live(&server.workflows, &server.shell.threads);
        Some(Live {
            needs_review: live.needs_you,
            running: live.running,
        })
    }

    /// What the tabs show, with the runs that go on.
    pub(super) fn sidebar_workflows(&self, live: Live, cx: &mut Context<Self>) -> list::Workflows {
        let runs = (self.sidebar_tab(cx) == Tab::Workflows)
            .then(|| self.render_sidebar_runs(cx))
            .flatten();
        list::Workflows { live, runs }
    }

    fn render_sidebar_runs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let server = self.servers.active()?;
        let on_page = server.workflows.open_run().map(|open| open.id());
        let several = self.servers.len() > 1;
        let name = self
            .servers
            .active_key()
            .filter(|_| several)
            .and_then(|key| list::Host::name_of(self, key));
        let app = Self::workflows_host(cx);
        let shown = runs_view::Shown {
            app: &app,
            workflows: &server.workflows,
            threads: &server.shell.threads,
            folds: &self.sidebar_tabs.folds,
            open_run: on_page.filter(|_| self.shown() == Shown::Workflows),
            open_thread: self.selected.as_ref(),
            server: name.map(SharedString::from),
        };
        Some(runs_view::runs(&shown, cx))
    }
}

impl Host for Workspace {
    fn show_run(&mut self, run: WorkflowRunId, window: &mut Window, cx: &mut Context<Self>) {
        self.open_workflow_run(run, window, cx);
    }

    fn unfold_run(&mut self, run: WorkflowRunId, open: bool, cx: &mut Context<Self>) {
        self.sidebar_tabs.folds.set(run, open);
        cx.notify();
    }

    fn show_workflows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_all_workflows(window, cx);
    }

    fn reload_runs(&mut self, cx: &mut Context<Self>) {
        if let Some(server) = self.servers.active_mut() {
            server::reload(&mut server.workflows, &server.backend);
        }
        self.draw_workflows(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
