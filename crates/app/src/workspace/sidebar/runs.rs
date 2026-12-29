//! What the sidebar lists, its threads or the workflows, which the buttons in the
//! top bar go between. The workflows are the list of the Workflows page
//! (`tern_scheduled_view::workflows::WorkflowsPage::aside`). It is there while the
//! page is open, and stays beside the thread of a step that it led to, as that
//! thread is on no other list.

use std::rc::Rc;

use tern_scheduled::workflows::sidebar::{self as runs, Fold, Folds};
use tern_scheduled::workflows::step_of;
use tern_scheduled_view::workflows::{ListPlace, Project, WorkflowsPage};
use tern_sidebar::groups;
use tern_sidebar_view::card::{Badge, project_badge};
use tern_sidebar_view::tabs;

use super::*;

/// What the sidebar keeps while the window is open.
#[derive(Default)]
pub(in crate::workspace) struct Tabs {
    /// The page whose place the thread of a step has, which its list led to.
    behind: Option<Entity<WorkflowsPage>>,
    folds: Folds,
    /// Set as a page that closes gives the focus back while the sidebar is hidden.
    pub(super) given_back: bool,
}

impl Workspace {
    /// The tab that is on. There is only one on a server that runs no workflows.
    pub(super) fn sidebar_tab(&self, cx: &App) -> Tab {
        match self.workflows_page() {
            Some(_) if workflows::are_on(cx) => Tab::Workflows,
            _ => Tab::Threads,
        }
    }

    /// The Workflows page, whether it is open or a thread has its place.
    pub(in crate::workspace) fn workflows_page(&self) -> Option<&Entity<WorkflowsPage>> {
        self.workflows
            .as_ref()
            .or(self.sidebar_tabs.behind.as_ref())
    }

    /// Has `open` open a thread from the list of the workflows, from their page or
    /// from the bar over the thread of a step. The list stays for one of a step,
    /// which is on no list of threads.
    pub(in crate::workspace) fn open_beside_workflows(
        &mut self,
        open: impl FnOnce(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        let page = self.workflows_page().cloned();
        let page = page.filter(|_| self.lists_workflows(cx));
        open(self, cx);
        let opened = self.selected_thread().filter(|_| !self.page_shows());
        if opened.is_some_and(|thread| step_of(thread).is_some()) {
            self.sidebar_tabs.behind = page;
        }
    }

    /// Lets go of the page that a thread has the place of, if there is one.
    pub(in crate::workspace) fn take_workflows_list(&mut self) -> Option<Entity<WorkflowsPage>> {
        self.sidebar_tabs.behind.take()
    }

    /// Whether the sidebar lists the workflows in the threads' place. It does also
    /// while it is hidden: their list goes and comes back with it.
    pub(in crate::workspace) fn lists_workflows(&self, cx: &App) -> bool {
        self.sidebar_tab(cx) == Tab::Workflows
    }

    /// Where the list of the Workflows page is. On a server that runs no workflows
    /// the sidebar keeps the threads, and the page has its list itself.
    pub(in crate::workspace) fn workflow_list_place(&self, cx: &App) -> ListPlace {
        match (self.lists_workflows(cx), self.sidebar_hidden) {
            (false, _) => ListPlace::Page,
            (true, false) => ListPlace::Sidebar,
            (true, true) => ListPlace::Hidden,
        }
    }

    /// Moves focus to the search of the workflows, and brings the sidebar back
    /// where it is hidden with their list.
    pub(in crate::workspace) fn focus_workflow_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.workflows_page().cloned() else {
            return;
        };
        if self.lists_workflows(cx) {
            self.sidebar_hidden = false;
        } else if !page.read(cx).has_list() {
            // What is open has the list's place on the page.
            return;
        }
        page.update(cx, |page, cx| page.focus_search(window, cx));
        cx.notify();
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
    pub(super) fn sidebar_workflows(&self, cx: &App) -> Option<AnyElement> {
        let page = self.workflows_page().filter(|_| self.lists_workflows(cx))?;
        Some(WorkflowsPage::aside(page))
    }
}

#[cfg(test)]
mod tests;
