//! The thread's pull request: its tab in the panel, its mark in the title
//! bar, copying its number, and opening a new thread on a pull request
//! checked out.

use tern_core::panel::{PanelTab, ToolTab};
use tern_git::branches::{Choice, Workspace as Place};
use tern_git::pull_request::{self, DisplayState};
use tern_git_view::checkout;
use tern_git_view::pull_request_panel::{self, PullRequestEvent, PullRequestPanel};
use tern_protocol::pull_request::{PreparePullRequestThreadResult, ThreadPullRequestLink};
use tern_protocol::shell::ProjectShell;

use super::*;
use tern_git_view::text::t;

impl Workspace {
    /// The pull request the thread on screen is about, with its project.
    pub(super) fn thread_pull_request(&self) -> Option<(ProjectId, ThreadPullRequestLink)> {
        let thread = self.selected_thread()?;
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
        if self.panel_tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
        } else {
            self.open_pull_request(window, cx);
        }
    }

    /// Shows the Pull Request tab.
    pub(super) fn open_pull_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pull_request.is_none() {
            let panel = cx.new(PullRequestPanel::new);
            let events = cx.subscribe_in(&panel, window, |this, _, event, window, cx| {
                this.pull_request_event(event, window, cx)
            });
            self.pull_request = Some((panel, events));
        }
        self.panel_tabs.open(
            PanelTab::Tool(ToolTab::PullRequest),
            &prefs::get(cx).panel_tools,
        );
        self.sync_pull_request(cx);
        cx.notify();
    }

    /// Tells the Pull Request tab, if open, which pull request the thread
    /// on screen is about.
    pub(super) fn sync_pull_request(&mut self, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.pull_request else {
            return;
        };
        let link = self.thread_pull_request();
        panel.update(cx, |panel, cx| panel.show(link, cx));
    }

    fn pull_request_event(
        &mut self,
        event: &PullRequestEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PullRequestEvent::LoadChecks(reference) => {
                #[cfg(debug_assertions)]
                if let (Some(result), Some((panel, _))) = (
                    pull_request_panel::fake::checks(reference),
                    &self.pull_request,
                ) {
                    panel.update(cx, |panel, cx| panel.receive(reference, result, cx));
                    return;
                }
                if let Some(backend) = self.backend() {
                    backend.pull_request_checks(reference.clone());
                }
            }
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

    /// The mark of the thread's pull request beside its title: its state's
    /// icon and its number, which open its tab.
    pub(super) fn render_pull_request_mark(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, link) = self.thread_pull_request()?;
        let state = link
            .snapshot
            .as_ref()
            .map_or(DisplayState::Open, |snapshot| {
                DisplayState::of(snapshot.state, snapshot.is_draft)
            });
        let color = pull_request_panel::tone_color(state.tone(), cx);
        let hover = cx.theme().accent;
        let tooltip = SharedString::from((t(cx).show_pull_request_tooltip)(link.number));
        Some(
            h_flex()
                .id("pull-request-mark")
                .flex_none()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_md()
                .text_xs()
                .text_color(color)
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(
                    Icon::empty()
                        .path(pull_request_panel::state_icon(state))
                        .size_3(),
                )
                .child(format!("#{}", link.number))
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .on_click(cx.listener(|this, _, window, cx| this.open_pull_request(window, cx)))
                .into_any_element(),
        )
    }

    /// The project on screen: the new thread's, the selected thread's, or
    /// else the first.
    pub(super) fn project_here(&self) -> Option<&ProjectShell> {
        let id = self.draft.clone().or_else(|| {
            self.selected_thread()
                .map(|thread| thread.project_id.clone())
        });
        let projects = &self.shell().projects;
        match id {
            Some(id) => projects.iter().find(|project| project.id == id),
            None => projects.first(),
        }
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
            self.notice = Some(t(cx).not_on_pull_request_head.into());
        }
    }
}
