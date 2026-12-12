//! The Git actions of the thread on screen, as upstream's Git actions
//! control shows them: their icons and labels, how a running one is going,
//! and the dialogs that ask before one runs.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_git::git_actions::{Label as ActionLabel, MenuItem, Progress, Reason};
use tern_protocol::git::ActionPhase;
use tern_ui::look::Lucide;

use crate::text::t;

/// Runs the action a dialog asked about, with the commit message typed and
/// whether the commit moves to a new branch.
pub type RunAction = Rc<dyn Fn(&str, bool, &mut App)>;

/// What the button of a running action says it does.
pub fn progress_label(progress: &Progress, cx: &App) -> String {
    let t = t(cx);
    match (&progress.hook, progress.phase) {
        (Some(hook), _) => (t.git_running_hook)(hook),
        (None, Some(ActionPhase::Branch)) => t.git_creating_branch.to_owned(),
        (None, Some(ActionPhase::Commit)) => t.git_committing.to_owned(),
        (None, Some(ActionPhase::Push)) => t.git_pushing.to_owned(),
        (None, Some(ActionPhase::Pr)) => t.git_creating_pr.to_owned(),
        (None, None) => t.git_starting.to_owned(),
    }
}

/// The icon beside the top bar's Git action.
pub fn action_icon(label: ActionLabel) -> Lucide {
    match label {
        ActionLabel::Commit | ActionLabel::CommitPush | ActionLabel::CommitPushPr => {
            Lucide::GitCommitHorizontal
        }
        ActionLabel::Push | ActionLabel::Publish => Lucide::CloudUpload,
        ActionLabel::PushPr | ActionLabel::CreatePr => Lucide::GitPullRequest,
        ActionLabel::Pull => Lucide::ArrowDownToLine,
        ActionLabel::Sync => Lucide::RefreshCw,
    }
}

pub fn action_label(label: ActionLabel, cx: &App) -> &'static str {
    let t = t(cx);
    match label {
        ActionLabel::Commit => t.git_commit,
        ActionLabel::CommitPush => t.git_commit_push,
        ActionLabel::CommitPushPr => t.git_commit_push_pr,
        ActionLabel::Push => t.git_push,
        ActionLabel::PushPr => t.git_push_pr,
        ActionLabel::CreatePr => t.git_create_pr,
        ActionLabel::Pull => t.git_pull,
        ActionLabel::Sync => t.git_sync,
        ActionLabel::Publish => t.git_publish,
    }
}

pub fn menu_label(item: MenuItem, cx: &App) -> &'static str {
    let t = t(cx);
    match item {
        MenuItem::Commit => t.git_commit,
        MenuItem::Push => t.git_push,
        MenuItem::CreatePr => t.git_create_pr,
    }
}

pub fn reason_text(reason: Reason, cx: &App) -> &'static str {
    let t = t(cx);
    match reason {
        Reason::Busy => t.git_busy,
        Reason::NoStatus => t.git_no_status,
        Reason::ReadFailed => t.git_status_failed,
        Reason::Detached => t.git_detached,
        Reason::UpToDate => t.git_up_to_date,
        Reason::NothingToPush => t.git_nothing_to_push,
        Reason::Diverged => t.git_diverged,
        Reason::Behind => t.git_behind,
        Reason::NoRemote => t.git_no_remote,
    }
}

/// Asks for the commit message of the action `run` starts. A blank one lets the server
/// write it. On the default branch it says where the push goes, and the
/// commit can move to a new branch instead.
pub fn commit_dialog(
    run: RunAction,
    label: &'static str,
    default_branch: Option<String>,
    can_branch: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let placeholder = t(cx).commit_message_placeholder;
    let field = cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(3, 10)
            .placeholder(placeholder)
    });
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            field.focus_handle(cx).focus(window, cx);
        }
        let t = t(cx);
        let run = |feature_branch: bool| {
            let (run, field) = (run.clone(), field.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let message = field.read(cx).value();
                run(&message, feature_branch, cx);
                window.close_dialog(cx);
            }
        };
        let note = default_branch
            .as_deref()
            .map(|branch| (t.pushes_to_default_branch)(branch));
        tern_ui::surfaces::dialog(dialog, cx)
            .title(t.commit_changes)
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t.commit_changes_body),
                    )
                    .children(
                        note.map(|note| div().text_sm().text_color(cx.theme().warning).child(note)),
                    )
                    .child(Textarea::new(&field)),
            )
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                    .when(can_branch, |footer| {
                        footer.child(
                            Button::new("commit-on-new-branch")
                                .label(t.commit_on_new_branch)
                                .on_click(run(true)),
                        )
                    })
                    .child(
                        Button::new("commit")
                            .primary()
                            .label(label)
                            .on_click(run(false)),
                    ),
            )
    });
}

/// Asks before pushing, or opening a pull request from, the default branch.
pub fn push_to_default_dialog(
    run: RunAction,
    label: &'static str,
    branch: String,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (run, t) = (run.clone(), t(cx));
        tern_ui::surfaces::alert(alert, cx)
            .title((t.push_to_default_title)(&branch))
            .description((t.push_to_default_body)(&branch))
            .ok_text(label)
            .cancel_text(t.cancel)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                run("", false, cx);
                true
            })
    });
}
