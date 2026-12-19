//! Committing the thread's work, pushing it and opening a pull request, from
//! a row of the thread panel's Git section, as upstream's Git actions
//! control does. `tern_git_view::thread_panel` draws the row.

use tern_git::git_actions::{self, Outcome, Progress, Reason, Request, Summary};
use tern_git::status_reads::GitReads;
use tern_git_view::git_actions::{RunAction, commit_dialog, push_to_default_dialog, reason_text};
use tern_git_view::thread_panel as git_panel;
use tern_protocol::git::{ActionProgressEvent, StackedAction};
use tern_protocol::vcs::{StatusInput, VCS_REFRESH_STATUS, VcsStatus};

use super::*;
use tern_git_view::text::t;

/// How long the line that reports a finished action stays.
const REPORT_TIME: std::time::Duration = std::time::Duration::from_secs(10);

/// The Git state of the thread on screen.
#[derive(Default)]
pub(super) struct ThreadGit {
    pub(super) reads: GitReads,
    running: Option<Running>,
    /// What the last action did, in which folder, for a while.
    report: Option<(String, Summary)>,
    _report_expiry: Option<Task<()>>,
}

struct Running {
    id: String,
    cwd: String,
    progress: Progress,
}

impl Workspace {
    /// The thread on screen, its project and the folder it works in.
    pub(super) fn git_target(&self) -> Option<(ThreadId, ProjectId, String)> {
        if self.draft.is_some() {
            return None;
        }
        let thread = self.selected_thread()?;
        let folder = self.thread_folder()?;
        Some((thread.id.clone(), thread.project_id.clone(), folder))
    }

    /// Forgets the Git state, for another server.
    pub(super) fn reset_git(&mut self) {
        self.thread_git = ThreadGit::default();
    }

    /// Follows a step of the running action.
    pub(super) fn git_progress(&mut self, event: ActionProgressEvent, cx: &mut Context<Self>) {
        let Some(running) = self.thread_git.running.as_mut() else {
            return;
        };
        if event.action_id() != Some(running.id.as_str()) {
            return;
        }
        match running.progress.apply(event) {
            Some(Outcome::Finished(summary)) => self.end_git_action(Ok(summary), cx),
            Some(Outcome::Failed(reason)) => self.end_git_action(Err(reason), cx),
            None => {}
        }
    }

    /// Ends the running action whose stream ended without saying how, as
    /// when the server refused it.
    pub(super) fn git_action_ended(
        &mut self,
        action_id: &str,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self
            .thread_git
            .running
            .as_ref()
            .is_some_and(|running| running.id == action_id)
        {
            let result = match error {
                Some(reason) => Err(reason),
                None => Ok(Summary::default()),
            };
            self.end_git_action(result, cx);
        }
    }

    fn end_git_action(&mut self, result: Result<Summary, String>, cx: &mut Context<Self>) {
        let Some(running) = self.thread_git.running.take() else {
            return;
        };
        match result {
            Ok(summary) => {
                self.thread_git.report = Some((running.cwd, summary));
                self.thread_git._report_expiry = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(REPORT_TIME).await;
                    let _ = this.update(cx, |this, cx| {
                        this.thread_git.report = None;
                        cx.notify();
                    });
                }));
            }
            Err(reason) => {
                let phase = running.progress.phase;
                self.error = Some((t(cx).git_step_failed)(phase, &reason).into());
            }
        }
        self.refresh_git();
        cx.notify();
    }

    /// Starts `action` on the thread's folder: a commit asks for its message,
    /// and a push from the default branch asks first.
    pub(super) fn start_git_action(
        &mut self,
        action: StackedAction,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A click from a row or a menu drawn before a read began starts
        // nothing from the status it showed: it says why and waits for the
        // answer.
        if let Some((_, _, cwd)) = self.git_target()
            && let Some(reason) = self.git_status_unsettled(&cwd)
        {
            self.unsettled_git_click(reason, cx);
            return;
        }
        let (Some(status), Some(target)) = (self.git_status(), self.git_target()) else {
            return;
        };
        let expected = status.ref_name.clone();
        let default_branch = git_actions::confirms_default_branch(action, status.is_default_ref)
            .then(|| expected.clone())
            .flatten();
        if !git_actions::commits(action) && default_branch.is_none() {
            self.check_git_action(&target, &expected, action, "", false, cx);
            return;
        }
        let can_branch = git_actions::can_use_feature_branch(action, Some(status));
        let workspace = cx.weak_entity();
        let run: RunAction = std::rc::Rc::new(move |message, feature_branch, cx| {
            // The workspace outlives its dialogs.
            let _ = workspace.update(cx, |this, cx| {
                this.check_git_action(&target, &expected, action, message, feature_branch, cx)
            });
        });
        if git_actions::commits(action) {
            commit_dialog(run, label, default_branch, can_branch, window, cx);
        } else if let Some(branch) = default_branch {
            push_to_default_dialog(run, label, branch, window, cx);
        }
    }

    /// A click on an action while the status shown may be out of date: one
    /// still read says so, and one whose read failed is read again.
    pub(super) fn unsettled_git_click(&mut self, reason: Reason, cx: &mut Context<Self>) {
        if reason == Reason::ReadFailed {
            self.refresh_git();
        } else {
            self.notice = Some(reason_text(reason, cx).into());
        }
        cx.notify();
    }

    /// Recheck HEAD before acting on a menu or a confirmation that may
    /// have been open while another process switched the checkout.
    fn check_git_action(
        &mut self,
        target: &(ThreadId, ProjectId, String),
        expected: &Option<String>,
        action: StackedAction,
        message: &str,
        feature_branch: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend() else {
            return;
        };
        let answer = backend.call::<_, VcsStatus>(
            VCS_REFRESH_STATUS,
            StatusInput {
                cwd: target.2.clone(),
                local_only: true,
            },
        );
        let (target, expected, message) = (target.clone(), expected.clone(), message.to_owned());
        cx.spawn(async move |workspace, cx| {
            let current = answer.await.ok().and_then(Result::ok);
            let _ = workspace.update(cx, |this, cx| {
                if this.git_target().as_ref() != Some(&target) {
                    return;
                }
                if !current.is_some_and(|status| status.is_repo && status.ref_name == expected) {
                    this.error = Some(t(cx).git_checkout_changed.into());
                    this.refresh_git();
                    cx.notify();
                    return;
                }
                if this.thread_git.running.is_none() {
                    this.run_git_action(action, &message, feature_branch, cx);
                }
            });
        })
        .detach();
    }

    fn run_git_action(
        &mut self,
        action: StackedAction,
        commit_message: &str,
        feature_branch: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some((thread, project, cwd)), Some(backend)) = (self.git_target(), self.backend())
        else {
            return;
        };
        let id = git_actions::new_action_id();
        let input = Request {
            action_id: id.clone(),
            cwd: &cwd,
            action,
            commit_message,
            feature_branch,
            thread: Some(&thread),
            project: Some(&project),
        }
        .input();
        backend.run_git_action(input);
        self.thread_git.running = Some(Running {
            id,
            cwd,
            progress: Progress::default(),
        });
        self.thread_git.report = None;
        self.error = None;
        cx.notify();
    }

    /// The Git control of the thread on screen, a row of the thread
    /// panel's Git section: the action its folder's state suggests, with
    /// the others in its menu, or how the one running is going.
    pub(super) fn render_git_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, _, folder) = self.git_target()?;
        let status = self.git_status().filter(|status| status.is_repo)?;
        let running = self
            .thread_git
            .running
            .as_ref()
            .filter(|running| running.cwd == folder);
        if let Some(running) = running {
            return Some(git_panel::running_action_row(&running.progress, cx));
        }
        let busy = self.thread_git.running.is_some();
        // While the status is read again, the row keeps what it showed but
        // starts nothing until the answer.
        let unsettled = self.git_status_unsettled(&folder);
        // Stashing runs the local git, so it shows only for a server on this
        // Mac.
        let stashes = self
            .offers_stashes()
            .then(|| self.stash_push_blocked(cx).is_none());
        let report = self
            .thread_git
            .report
            .as_ref()
            .filter(|(cwd, _)| *cwd == folder)
            .map(|(_, summary)| summary);
        let row = git_panel::ActionRow {
            status,
            busy,
            unsettled,
            stashes,
            report,
        };
        Some(git_panel::action_row(row, cx))
    }
}
