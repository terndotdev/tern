//! Starting threads without a project. They belong to the server's No project
//! (`tern_sidebar::no_project`), which the server makes when first asked, and
//! each works in a new folder of its own. A server whose config names no
//! folder for them cannot start them, so nothing offers to there, and the
//! command, which the menu bar and the shortcuts always have, says why.
//!
//! Ported from `useScratchProject.ts` and `NoProjectsHero.tsx` in
//! `upstream/apps/web/src`. Upstream prefers the machine it runs on over the
//! one on screen; tern starts the thread on the active server, as it does
//! every other.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use serde_json::json;
use tern_core::RpcError;
use tern_protocol::project::{ENSURE_SCRATCH, EnsureScratchResult};
use tern_protocol::shell::ProjectShell;
use tern_sidebar::no_project::Refusal;

use super::*;
use crate::state::Made;

/// Asks the server for its No project, which it makes unless it is there.
pub(super) fn ask(backend: &Backend) -> impl Future<Output = Made> + use<> {
    let answer = backend.call::<_, EnsureScratchResult>(ENSURE_SCRATCH, json!({}));
    async move {
        // A backend that stopped dropped the question.
        let made = answer.await.unwrap_or(Err(RpcError::Interrupted));
        made.map(|made| made.project_id).map_err(Refusal::from)
    }
}

impl Workspace {
    /// Whether the active server starts threads without a project.
    pub(super) fn offers_no_project(&self) -> bool {
        self.servers()
            .active()
            .is_some_and(|server| server.offers_no_project())
    }

    /// Whether `project` is the active server's No project.
    pub(super) fn is_no_project_here(&self, project: &ProjectShell) -> bool {
        self.servers()
            .active()
            .is_some_and(|server| server.is_no_project(project))
    }

    /// Whether `thread` of the active server is one without a project, whose
    /// folder is a plain one and no worktree.
    pub(super) fn is_without_project(&self, thread: &ThreadShell) -> bool {
        let mut projects = self.shell().projects.iter();
        projects.any(|project| project.id == thread.project_id && self.is_no_project_here(project))
    }

    /// Whether the active server has no thread to choose and no project but,
    /// at most, its No project.
    pub(super) fn has_no_projects(&self) -> bool {
        let shell = self.shell();
        shell.threads.is_empty()
            && shell
                .projects
                .iter()
                .all(|project| self.is_no_project_here(project))
    }

    /// Opens a new thread without a project, once the server has the No
    /// project it belongs to. When it `carries`, it takes the place of the
    /// new thread on screen, with what was typed and chosen for that one.
    pub(super) fn new_thread_without_project(&mut self, carries: bool, cx: &mut Context<Self>) {
        self.take(Input::StartWithoutProject { carries }, cx);
    }

    pub(super) fn say_no_project_refused(&mut self, refusal: Refusal, cx: &mut Context<Self>) {
        let t = t(cx);
        let failure: Failure = match refusal {
            Refusal::TooOld => t.server_needs_projects.into(),
            Refusal::Failed(reason) => (t.could_not_start_without_project)(&reason).into(),
        };
        self.fail(failure, cx);
    }

    /// What shows on a server without projects: the ways to start.
    pub(super) fn render_no_projects(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let offered = self.offers_no_project();
        let hint = if offered {
            t.add_a_project_or_not
        } else {
            t.add_a_project
        };
        let add = Button::new("add-first-project")
            .primary()
            .small()
            .icon(Icon::new(Lucide::FolderPlus))
            .label(sidebar_text(cx).add_project)
            .on_click(cx.listener(|this, _, window, cx| this.pick_project(window, cx)));
        let without = Button::new("start-without-project")
            .outline()
            .small()
            .icon(Icon::new(Lucide::MessageSquareDashed))
            .label(t.start_without_project)
            .loading(self.state.awaits_no_project())
            .tooltip_with_action(
                t.menu_new_thread_without_project,
                &NewThreadWithoutProject,
                None,
            )
            .on_click(cx.listener(|this, _, _, cx| this.new_thread_without_project(false, cx)));
        look::empty_state(
            Lucide::MessagesSquare,
            t.what_to_work_on,
            Some(hint.into()),
            cx,
        )
        .child(
            h_flex()
                .mt_2()
                .gap_2()
                .flex_wrap()
                .justify_center()
                .child(add)
                .children(offered.then_some(without)),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests;
