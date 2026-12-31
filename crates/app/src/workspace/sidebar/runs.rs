//! What the sidebar lists, its threads or the workflows, which the buttons in the
//! top bar go between. The workflows are the list of the Workflows page
//! (`tern_scheduled_view::workflows::WorkflowsPage::aside`). It is there while the
//! page is open, and stays beside the thread of a step that it led to, as that
//! thread is on no other list.

use std::rc::Rc;

use tern_scheduled::workflows::sidebar::{self as runs, Fold};
use tern_scheduled_view::workflows::{ListPlace, Project, WorkflowsPage};
use tern_sidebar::groups;
use tern_sidebar_view::card::{Badge, project_badge};
use tern_sidebar_view::tabs;

use super::*;

impl Workspace {
    /// The tab that is on. There is only one on a server that runs no workflows.
    pub(super) fn sidebar_tab(&self) -> Tab {
        match self.state.lists_workflows() {
            true => Tab::Workflows,
            false => Tab::Threads,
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
        let id = self.state.workflows_page();
        let id = id.filter(|_| self.state.lists_workflows());
        let page = self.stage.pages.workflows().cloned();
        open(self, cx);
        let Some((id, page)) = id.zip(page) else {
            return;
        };
        self.change_pages(PageChange::StaysBehind(id), cx);
        if self.state.workflows_page() == Some(id) {
            self.stage.pages.insert(id, PageView::Workflows(page));
        }
    }

    /// Where the list of the Workflows page is. On a server that runs no workflows
    /// the sidebar keeps the threads, and the page has its list itself.
    pub(in crate::workspace) fn workflow_list_place(&self) -> ListPlace {
        match (self.state.lists_workflows(), self.sidebar_hidden) {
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
        let Some(page) = self.stage.pages.workflows().cloned() else {
            return;
        };
        if self.state.lists_workflows() {
            self.sidebar_hidden = false;
        } else if !page.read(cx).has_list() {
            // What is open has the list's place on the page.
            return;
        }
        page.update(cx, |page, cx| page.focus_search(window, cx));
        cx.notify();
    }

    /// Shows what is in `fold` of the workflows, or hides it.
    pub(in crate::workspace) fn fold_workflows(
        &mut self,
        fold: Fold,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        self.change_pages(PageChange::Fold { fold, open }, cx);
        self.draw_workflows(cx);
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
        let workflows = self.state.workflows().filter(|_| workflows::are_on(cx))?;
        let live = runs::live(workflows, &self.shell().threads);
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
        let locked = self.state.lock_reason().is_some();
        let show = Rc::new(cx.listener(|this, tab: &Tab, window, cx| {
            this.show_sidebar_tab(*tab, window, cx);
        }));
        let show = move |tab: Tab, window: &mut Window, cx: &mut App| show(&tab, window, cx);
        let tabs = tabs::tabs(self.sidebar_tab(), live, locked, show, cx);
        Some(tabs.into_any_element())
    }

    fn show_sidebar_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        match tab {
            Tab::Threads => self.close_workflows(window, cx),
            Tab::Workflows => self.open_workflows(window, cx),
        }
    }

    /// The list of the workflows, while it has the threads' place.
    pub(super) fn sidebar_workflows(&self) -> Option<AnyElement> {
        let page = self.stage.pages.workflows();
        let page = page.filter(|_| self.state.lists_workflows())?;
        Some(WorkflowsPage::aside(page))
    }
}

#[cfg(test)]
mod tests;
