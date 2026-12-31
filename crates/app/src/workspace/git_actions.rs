//! Committing the thread's work, pushing it and opening a pull request, from
//! a row of the thread panel's Git section, as upstream's Git actions
//! control does. The state runs them. This asks the user what it wants
//! confirmed, and says what comes of them. `tern_git_view::thread_panel` draws
//! the row.

use std::rc::Rc;

use tern_git::git_actions::{Failed, Reason};
use tern_git_view::git_actions::{RunAction, commit_dialog, push_to_default_dialog, reason_text};
use tern_git_view::text::t;
use tern_git_view::thread_panel::{
    self as git_panel, ActionRow, Explain, Offered, Run, ShowChanges, ShowPullRequest, ShowStashes,
    StashChanges,
};
use tern_ui::Sends;

use super::*;
use crate::state::{GitAction, GitAsk, GitChange, GitConfirm};

impl Workspace {
    /// What the thread panel's Git section asks by, of the thread it is drawn for.
    pub(super) fn git_asks(&self, cx: &Context<Self>) -> git_panel::Asks {
        git_panel::Asks::new(
            self.on_click(
                |this, ShowPullRequest, window, cx| this.open_pull_request(window, cx),
                cx,
            ),
            self.on_click(|this, ShowChanges, _, cx| this.open_changes(None, cx), cx),
            self.asks_of_git(
                |Run { action, label }| GitAsk::Run {
                    kind: action,
                    label,
                },
                cx,
            ),
            self.asks_of_git(|Explain(reason)| GitAsk::Explain(reason), cx),
            self.on_click(
                |this, StashChanges, window, cx| this.ask_stash(window, cx),
                cx,
            ),
            self.on_click(|this, ShowStashes, _, cx| this.open_source_control(cx), cx),
        )
    }

    fn asks_of_git<T: 'static>(&self, ask: fn(T) -> GitAsk, cx: &Context<Self>) -> Sends<T> {
        let place = self.state.place();
        self.sending(
            move |asked| Input::At(place, Ask::Git(ask(asked))),
            |this, input, _, cx| this.take(input, cx),
            cx,
        )
    }

    /// A click on something that is not in the state yet. Like one that is, it does
    /// nothing once the window is elsewhere than it was drawn for.
    fn on_click<T: 'static>(
        &self,
        run: fn(&mut Self, T, &mut Window, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Sends<T> {
        let place = self.state.place();
        self.sending(
            move |asked| (place, run, asked),
            |this, (place, run, asked), window, cx| {
                if place == this.state.place() {
                    run(this, asked, window, cx);
                }
            },
            cx,
        )
    }

    fn sending<T: 'static, I: 'static>(
        &self,
        wrap: impl Fn(T) -> I + 'static,
        take: fn(&mut Self, I, &mut Window, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Sends<T> {
        #[expect(
            clippy::disallowed_methods,
            reason = "it is used once the update that sends is over"
        )]
        let workspace = cx.weak_entity();
        Sends::new(workspace, self.door.window(), wrap, take)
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
    pub(super) fn git_action_row(&self, cx: &App) -> Option<ActionRow<'_>> {
        let folder = self.thread_folder()?;
        let status = self.git_status().filter(|status| status.is_repo)?;
        let runs = self.state.git_runs();
        if let Some(progress) = runs.progress(&folder) {
            return Some(ActionRow::Running(progress));
        }
        // While the status is read again, the row keeps what it showed but
        // starts nothing until the answer.
        let unsettled = self.state.git_unsettled(&folder);
        // Stashing runs the local git, so it shows only for a server on this
        // Mac.
        let stashes = self
            .offers_stashes()
            .then(|| self.stash_push_blocked(cx).is_none());
        Some(ActionRow::Offered(Offered {
            status,
            busy: runs.is_running(),
            unsettled,
            stashes,
            report: runs.report(&folder),
        }))
    }
}
