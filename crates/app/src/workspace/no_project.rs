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
use tern_l10n::Locale;
use tern_protocol::project::{ENSURE_SCRATCH, EnsureScratchResult};
use tern_protocol::shell::ProjectShell;
use tern_sidebar::no_project;
use tokio::sync::oneshot;

use super::*;

/// The No project a new thread waits for.
pub(super) struct Opening {
    /// The thread or new thread on screen as the user asked. Once they have
    /// gone elsewhere, nothing opens over what they went to.
    from: (Option<ThreadId>, Option<ProjectId>),
    /// Whether what the new thread on screen holds comes along.
    carries: bool,
    /// The project, once the server said which. The new thread opens when the
    /// shell lists it.
    project: Option<ProjectId>,
    _answer: Task<()>,
}

/// Why the server did not give its No project.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    /// It is from before it could.
    TooOld,
    Failed(String),
}

impl From<RpcError> for Refusal {
    fn from(error: RpcError) -> Self {
        let said = match &error {
            // An unknown method ends the request this way.
            RpcError::Defect(defect) if defect.to_string().contains(ENSURE_SCRATCH) => {
                return Self::TooOld;
            }
            // The server words it for the user, with what to do about it.
            RpcError::Failed(error) => error["message"].as_str(),
            _ => None,
        };
        Self::Failed(said.map_or_else(|| error.to_string(), str::to_owned))
    }
}

/// Asks the server for its No project, which it makes unless it is there.
fn ask(backend: &Backend) -> oneshot::Receiver<Result<ProjectId, Refusal>> {
    let (reply, answer) = oneshot::channel();
    backend.with_connection(move |_: &mut (), connection, _| {
        let connection = connection.clone();
        tokio::spawn(async move {
            let made = connection
                .call::<EnsureScratchResult>(ENSURE_SCRATCH, json!({}))
                .await;
            // The workspace may have stopped waiting.
            let _ = reply.send(made.map(|made| made.project_id).map_err(Refusal::from));
        });
    });
    answer
}

impl Server {
    /// The folder of its No project, on a server that starts threads without
    /// a project.
    fn no_project_folder(&self) -> Option<&str> {
        self.config.as_ref()?.scratch_workspace_root.as_deref()
    }

    pub(super) fn is_no_project(&self, project: &ProjectShell) -> bool {
        no_project::is_no_project(project, self.no_project_folder())
    }

    /// Calls its No project what `locale` does, as the shell and the config
    /// come and the language changes.
    pub(super) fn name_no_project(&mut self, locale: Locale) {
        let folder = self
            .config
            .as_ref()
            .and_then(|config| config.scratch_workspace_root.as_deref());
        no_project::name_in(&mut self.shell.projects, folder, locale);
    }
}

impl Workspace {
    /// Whether the active server starts threads without a project.
    pub(super) fn offers_no_project(&self) -> bool {
        self.servers
            .active()
            .is_some_and(|server| server.no_project_folder().is_some())
    }

    /// Whether `project` is the active server's No project.
    pub(super) fn is_no_project_here(&self, project: &ProjectShell) -> bool {
        self.servers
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
        let listed = self
            .shell()
            .projects
            .iter()
            .find(|project| self.is_no_project_here(project))
            .map(|project| project.id.clone());
        if let Some(project) = listed {
            self.open_draft(project, carries, cx);
            return;
        }
        let Some(answer) = self.backend().map(ask) else {
            return;
        };
        self.error = None;
        let answer = cx.spawn(async move |this, cx| {
            // A backend that stopped dropped the question.
            let made = answer
                .await
                .unwrap_or_else(|_| Err(RpcError::Interrupted.into()));
            let _ = this.update(cx, |this, cx| this.no_project_answered(made, cx));
        });
        self.no_project = Some(Opening {
            from: (self.selected.clone(), self.draft.clone()),
            carries,
            project: None,
            _answer: answer,
        });
        cx.notify();
    }

    fn no_project_answered(&mut self, made: Result<ProjectId, Refusal>, cx: &mut Context<Self>) {
        match made {
            Ok(project) => {
                if let Some(opening) = &mut self.no_project {
                    opening.project = Some(project);
                }
                self.open_no_project(cx);
            }
            Err(refusal) => {
                self.no_project = None;
                let t = t(cx);
                self.error = Some(match refusal {
                    Refusal::TooOld => t.server_needs_projects.into(),
                    Refusal::Failed(reason) => (t.could_not_start_without_project)(&reason).into(),
                });
                cx.notify();
            }
        }
    }

    /// Opens the new thread that waits for the No project, once the server
    /// made it and the shell lists it, whichever comes last.
    pub(super) fn open_no_project(&mut self, cx: &mut Context<Self>) {
        let Some(opening) = &self.no_project else {
            return;
        };
        if opening.from != (self.selected.clone(), self.draft.clone()) {
            self.no_project = None;
            return;
        }
        let carries = opening.carries;
        let made = opening.project.clone().filter(|made| {
            let mut projects = self.shell().projects.iter();
            projects.any(|project| &project.id == made)
        });
        if let Some(project) = made {
            self.no_project = None;
            self.open_draft(project, carries, cx);
        }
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
            .loading(self.no_project.is_some())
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
