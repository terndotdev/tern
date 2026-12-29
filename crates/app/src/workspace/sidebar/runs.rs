//! What the sidebar lists, its threads or the active server's workflow runs,
//! which the buttons in the top bar go between. The runs are there while the
//! Workflows page is open, and stay beside the thread of a step that led there,
//! as that thread is on no other list. They are as
//! `tern_scheduled_view::workflows::sidebar` draws them, and what its rows ask is
//! here too.

use std::rc::Rc;

use tern_protocol::ids::WorkflowRunId;
use tern_scheduled::workflows::server;
use tern_scheduled::workflows::sidebar::{self as runs, Fold, Folds};
use tern_scheduled_view::workflows::Project;
use tern_scheduled_view::workflows::sidebar::{self as runs_view, Host};
use tern_sidebar::groups;
use tern_sidebar_view::card::{Badge, project_badge};
use tern_sidebar_view::tabs;

use super::*;

/// What the sidebar keeps of the workflows, while the window is open.
#[derive(Default)]
pub(in crate::workspace) struct Tabs {
    /// Whether their list stays beside the thread of a step, which it led to.
    stays: bool,
    folds: Folds,
}

impl Workspace {
    /// The tab that is on. There is only one on a server that runs no workflows.
    pub(super) fn sidebar_tab(&self, cx: &App) -> Tab {
        match self.workflows.is_some() || self.sidebar_tabs.stays {
            true if workflows::are_on(cx) => Tab::Workflows,
            _ => Tab::Threads,
        }
    }

    /// Has `open` open a thread from the list of the workflows, from their page or
    /// from the bar over the thread of a step. The list stays for one of a step,
    /// which is on no list of threads.
    pub(in crate::workspace) fn open_beside_workflows(
        &mut self,
        open: impl FnOnce(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        let listed = self.lists_workflows(cx);
        open(self, cx);
        let opened = self.selected_thread().filter(|_| !self.page_shows());
        if opened.is_some_and(|thread| thread.workflow_run.is_some()) {
            self.sidebar_tabs.stays = listed;
        }
    }

    /// Lets the threads be listed again once no page is open. Says whether the
    /// workflows were, beside a thread.
    pub(in crate::workspace) fn take_workflows_list(&mut self) -> bool {
        std::mem::take(&mut self.sidebar_tabs.stays)
    }

    /// Whether the sidebar lists the workflows. Hidden, or on a server that runs
    /// none, it does not.
    pub(in crate::workspace) fn lists_workflows(&self, cx: &App) -> bool {
        !self.sidebar_hidden && self.sidebar_tab(cx) == Tab::Workflows
    }

    pub(in crate::workspace) fn workflow_folds(&self) -> &Folds {
        &self.sidebar_tabs.folds
    }

    /// Shows what is in `fold` of the workflows, or hides it.
    pub(in crate::workspace) fn fold_workflows(
        &mut self,
        fold: Fold,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_tabs.folds.set(fold, open);
        self.draw_workflows(cx);
        cx.notify();
    }

    /// The projects of the active server, as its threads are listed under them.
    pub(in crate::workspace) fn listed_projects(&self, cx: &App) -> Vec<Project> {
        let (shell, settings) = (self.shell(), &prefs::get(cx).sidebar);
        let mut listed = groups::group_projects(&shell.projects, settings);
        groups::sort_groups(&mut listed, &shell.threads, settings.project_sort);
        let listed = listed.into_iter().map(|group| {
            let first = group.representative();
            let name = SharedString::from(first.title.clone());
            let (title, no_project) = (name.clone(), self.is_no_project_here(first));
            let badge = move |cx: &App| {
                let badge = match no_project {
                    true => Badge::NoProject,
                    false => Badge::Project(&title),
                };
                project_badge(badge, cx).into_any_element()
            };
            let others = group.projects.iter().filter(|other| other.id != first.id);
            Project {
                name,
                badge: Some(Rc::new(badge)),
                ids: std::iter::once(first)
                    .chain(others.copied())
                    .map(|project| project.id.clone())
                    .collect(),
                key: group.key,
            }
        });
        listed.collect()
    }

    /// How many of the active server's runs go on. `None` while it runs no
    /// workflows.
    fn live_runs(&self, cx: &App) -> Option<Live> {
        let server = self.servers.active().filter(|_| workflows::are_on(cx))?;
        let live = runs::live(&server.workflows, &server.shell.threads);
        Some(Live {
            needs_review: live.needs_you,
            running: live.running,
        })
    }

    /// The buttons over the sidebar that go between the threads and the
    /// workflows, on a server that runs these.
    pub(in crate::workspace) fn render_sidebar_tabs(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let live = self.live_runs(cx)?;
        let locked = self.node_lock.is_some();
        let show = Rc::new(cx.listener(|this, tab: &Tab, window, cx| {
            this.show_sidebar_tab(*tab, window, cx);
        }));
        let show = move |tab: Tab, window: &mut Window, cx: &mut App| show(&tab, window, cx);
        let tabs = tabs::tabs(self.sidebar_tab(cx), live, locked, show, cx);
        Some(tabs.into_any_element())
    }

    fn show_sidebar_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        match tab {
            Tab::Threads => self.close_workflows(window, cx),
            Tab::Workflows => self.open_workflows(window, cx),
        }
    }

    /// The list of the workflows, while it has the threads' place.
    pub(super) fn sidebar_workflows(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let server = self.servers.active().filter(|_| self.lists_workflows(cx))?;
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
        self.fold_workflows(Fold::Run(run), open, cx);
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
