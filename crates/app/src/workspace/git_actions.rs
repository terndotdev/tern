//! Committing the thread's work, pushing it and opening a pull request, from
//! a row of the thread panel's Git section, as upstream's Git actions
//! control does. The state runs them. This asks the user what it wants
//! confirmed, and says what comes of them. `tern_git_view::thread_panel` draws
//! the row.

use std::rc::Rc;

use tern_git::git_actions::{Failed, Reason};
use tern_git_view::git_actions::{RunAction, commit_dialog, push_to_default_dialog, reason_text};
use tern_git_view::text::t;
use tern_git_view::thread_panel as git_panel;
use tern_protocol::git::StackedAction;

use super::*;
use crate::state::{GitAction, GitAsk, GitChange, GitConfirm};

impl Workspace {
    /// Starts an action on the folder of the thread on screen, which its control
    /// called `label`.
    pub(super) fn start_git_action(
        &mut self,
        kind: StackedAction,
        label: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.ask_of_git(GitAsk::Run { kind, label }, cx);
    }

    /// A click where nothing starts.
    pub(super) fn explain_git(&mut self, reason: Reason, cx: &mut Context<Self>) {
        self.ask_of_git(GitAsk::Explain(reason), cx);
    }

    fn ask_of_git(&mut self, ask: GitAsk, cx: &mut Context<Self>) {
        self.take(Input::At(self.state.place(), Ask::Git(ask)), cx);
    }

    /// Asks the user what an action waits for: a message to commit with, or whether to
    /// push the default branch.
    pub(super) fn confirm_git_action(&mut self, confirm: GitConfirm, cx: &mut Context<Self>) {
        let GitConfirm {
            kind,
            at,
            label,
            default_branch,
            can_use_new_branch,
        } = confirm;
        let door = self.door.clone();
        #[expect(
            clippy::disallowed_methods,
            reason = "the dialog uses it once this update is over"
        )]
        let workspace = cx.weak_entity();
        cx.defer(move |cx| {
            let run: RunAction = Rc::new(move |message, on_new_branch, cx| {
                let action = GitAction {
                    kind,
                    at: at.clone(),
                    message: message.to_owned(),
                    on_new_branch,
                };
                // The workspace outlives its dialogs.
                let _ = workspace.update(cx, |this, cx| {
                    this.take(Input::Git(GitChange::Run(action)), cx);
                });
            });
            #[expect(
                clippy::disallowed_methods,
                reason = "it runs once the update that asks is over"
            )]
            let _ = door
                .window()
                .update(cx, |_, window, cx| match default_branch {
                    Some(branch) if !tern_git::git_actions::commits(kind) => {
                        push_to_default_dialog(run, label, branch, window, cx);
                    }
                    branch => commit_dialog(run, label, branch, can_use_new_branch, window, cx),
                });
        });
    }

    pub(super) fn say_git_reason(&mut self, reason: Reason, cx: &App) {
        self.notice = Some(reason_text(reason, cx).into());
    }

    pub(super) fn git_action_failed(&mut self, failed: Failed, cx: &mut Context<Self>) {
        let Failed { phase, reason } = failed;
        self.fail((t(cx).git_step_failed)(phase, &reason), cx);
    }

    /// The Git control of the thread on screen, a row of the thread
    /// panel's Git section: the action its folder's state suggests, with
    /// the others in its menu, or how the one running is going.
    pub(super) fn render_git_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let folder = self.thread_folder()?;
        let status = self.git_status().filter(|status| status.is_repo)?;
        let runs = self.state.git_runs();
        if let Some(progress) = runs.progress(&folder) {
            return Some(git_panel::running_action_row(progress, cx));
        }
        // While the status is read again, the row keeps what it showed but
        // starts nothing until the answer.
        let unsettled = self.state.git_unsettled(&folder);
        // Stashing runs the local git, so it shows only for a server on this
        // Mac.
        let stashes = self
            .offers_stashes()
            .then(|| self.stash_push_blocked(cx).is_none());
        let row = git_panel::ActionRow {
            status,
            busy: runs.is_running(),
            unsettled,
            stashes,
            report: runs.report(&folder),
        };
        Some(git_panel::action_row(row, cx))
    }
}
