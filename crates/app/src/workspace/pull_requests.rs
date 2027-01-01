//! The thread's pull request: its tab in the panel, its mark in the title
//! bar, copying its number, and opening a new thread on a pull request
//! checked out.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use tern_core::panel::{PanelTab, ToolTab};
use tern_git::branches::{Choice, Workspace as Place};
use tern_git::pull_request;
use tern_git_view::checkout;
use tern_git_view::pull_request_mark;
use tern_git_view::pull_request_panel::{self, PullRequestEvent, PullRequestPanel};
use tern_protocol::pull_request::{PreparePullRequestThreadResult, ThreadPullRequestLink};
use tern_protocol::shell::ProjectShell;

use super::*;
use crate::state::Slot;
use tern_git_view::text::t;

impl Workspace {
    /// The pull request the thread on screen is about, with its project.
    pub(super) fn thread_pull_request(&self) -> Option<(ProjectId, ThreadPullRequestLink)> {
        self.pull_request_of(self.selected_thread()?)
    }

    /// The pull request `thread` is about, with its project.
    pub(super) fn pull_request_of(
        &self,
        thread: &ThreadShell,
    ) -> Option<(ProjectId, ThreadPullRequestLink)> {
        #[cfg(debug_assertions)]
        if let Some(link) = pull_request_panel::fake::link(self.shell(), thread) {
            return Some((thread.project_id.clone(), link));
        }
        let link = pull_request::current(&thread.pull_requests)?.clone();
        Some((thread.project_id.clone(), link))
    }

    /// Shows the Pull Request tab, or hides it when it shows.
    pub(super) fn toggle_pull_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::PullRequest);
        if self.panel().tabs().is_active(&tab) {
            self.close_panel_tab(&tab, cx);
        } else {
            self.open_pull_request(window, cx);
        }
    }

    /// Shows the Pull Request tab.
    pub(super) fn open_pull_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.place_pull_request(self.panel().slot(), window, cx);
        self.sync_pull_request(cx);
        cx.notify();
    }

    /// Puts the Pull Request tab in the panel at `slot`, for
    /// [`Self::sync_pull_request`] to tell it what it shows.
    pub(super) fn place_pull_request(
        &mut self,
        slot: Slot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pull_request = &mut self.stage.panels.views_mut(slot).pull_request;
        if pull_request.is_none() {
            let panel = cx.new(PullRequestPanel::new);
            let events = cx.subscribe_in(&panel, window, |this, _, event, window, cx| {
                this.pull_request_event(event, window, cx)
            });
            *pull_request = Some((panel, events));
        }
        self.open_tab(slot, PanelTab::Tool(ToolTab::PullRequest), cx);
    }

    /// Tells the Pull Request tab, if open, which pull request the thread
    /// on screen is about.
    pub(super) fn sync_pull_request(&mut self, cx: &mut Context<Self>) {
        let views = self.views();
        let Some((panel, _)) = views.and_then(|views| views.pull_request.as_ref()) else {
            return;
        };
        let link = self.thread_pull_request();
        let backend = self.backend().cloned();
        panel.update(cx, |panel, cx| panel.show(link, backend, cx));
    }

    fn pull_request_event(
        &mut self,
        event: &PullRequestEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PullRequestEvent::CheckOut => self.open_checkout_dialog(window, cx),
        }
    }

    /// Copies the number of the thread's pull request, as upstream's
    /// Command-Shift-K does.
    pub(super) fn copy_pull_request_number(&mut self, cx: &mut Context<Self>) {
        if let Some((_, link)) = self.thread_pull_request() {
            menus::copy_text(&format!("#{}", link.number), cx);
        }
    }

    /// The mark of the thread's pull request beside its title, which opens
    /// its tab.
    pub(super) fn render_pull_request_mark(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, link) = self.thread_pull_request()?;
        Some(pull_request_mark::mark(&link, Self::open_pull_request, cx))
    }

    /// The project on screen: the new thread's, the selected thread's, or
    /// else the first.
    pub(super) fn project_here(&self) -> Option<&ProjectShell> {
        let id = self.state.draft().cloned().or_else(|| {
            self.selected_thread()
                .map(|thread| thread.project_id.clone())
        });
        let projects = &self.shell().projects;
        match id {
            Some(id) => projects.iter().find(|project| project.id == id),
            None => self.first_project(),
        }
    }

    /// The first project the server lists. The No project comes after every
    /// other.
    pub(super) fn first_project(&self) -> Option<&ProjectShell> {
        let projects = &self.shell().projects;
        projects
            .iter()
            .find(|project| !self.is_no_project_here(project))
            .or(projects.first())
    }

    /// Opens the dialog that checks a pull request out for a new thread in
    /// the project on screen.
    pub(super) fn open_checkout_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(backend)) = (self.project_here(), self.backend()) else {
            return;
        };
        let (project, cwd, backend) = (
            project.id.clone(),
            project.workspace_root.clone(),
            backend.clone(),
        );
        let workspace = cx.weak_entity();
        let start: checkout::Start = std::rc::Rc::new(move |project, prepared, cx| {
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.start_on_pull_request(project, prepared, cx)
            });
        });
        checkout::open(project, cwd, backend, start, window, cx);
    }

    /// Opens a new thread in `project` on the branch a pull request was
    /// checked out on, in the worktree made for it if one was.
    fn start_on_pull_request(
        &mut self,
        project: ProjectId,
        prepared: PreparePullRequestThreadResult,
        cx: &mut Context<Self>,
    ) {
        self.new_thread(project, cx);
        let workspace = prepared.worktree_path.map_or(Place::Local, Place::Worktree);
        self.set_draft_workspace(
            Choice {
                workspace,
                branch: Some(prepared.branch),
            },
            cx,
        );
        if !prepared.is_on_pull_request_head {
            self.say(t(cx).not_on_pull_request_head, cx);
        }
    }
}
