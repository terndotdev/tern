//! The stashes of the thread's folder: what a stash is called, why a stash
//! command cannot run, how the last one ended, and the dialogs that stash
//! the working changes and drop a stash.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_git::stash::{Action, Blocked, Done, Failure, Op, Stash};

use crate::text::t;

/// Runs a stash command a dialog asked for.
pub type Run = Rc<dyn Fn(Op, &mut App)>;

/// Asks for a message and whether to take the untracked files, then hands
/// the stash command to `stash`.
pub fn ask(stash: Run, window: &mut Window, cx: &mut App) {
    let placeholder = t(cx).stash_message_placeholder;
    let field = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    let untracked = Rc::new(std::cell::Cell::new(true));
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            field.focus_handle(cx).focus(window, cx);
        }
        let t = t(cx);
        let stash = {
            let (stash, field, untracked) = (stash.clone(), field.clone(), untracked.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let op = Op::Push {
                    message: field.read(cx).value().to_string(),
                    include_untracked: untracked.get(),
                };
                stash(op, cx);
                window.close_dialog(cx);
            }
        };
        let toggle = untracked.clone();
        tern_ui::surfaces::dialog(dialog, cx)
            .title(t.stash_changes_title)
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t.stash_changes_body),
                    )
                    .child(Input::new(&field))
                    .child(
                        Checkbox::new("stash-untracked")
                            .label(t.stash_include_untracked)
                            .checked(untracked.get())
                            .on_click(move |checked, window, _| {
                                toggle.set(*checked);
                                window.refresh();
                            }),
                    ),
            )
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                    .child(
                        Button::new("stash")
                            .primary()
                            .label(t.stash_confirm)
                            .on_click(stash),
                    ),
            )
    });
}

/// Asks before dropping `picked`, which cannot be undone, then hands the
/// command to `drop`.
pub fn confirm_drop(picked: &Stash, drop: Run, window: &mut Window, cx: &mut App) {
    let (oid, title) = (picked.oid.clone(), title(picked, cx));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (oid, drop, t) = (oid.clone(), drop.clone(), t(cx));
        tern_ui::surfaces::alert(alert, cx)
            .title(t.drop_stash_title)
            .description((t.drop_stash_body)(&title))
            .ok_text(t.stash_drop)
            .cancel_text(t.cancel)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                let op = Op::Entry(Action::Drop, oid.clone());
                drop(op, cx);
                true
            })
    });
}

/// The line saying how `op` ended, and its color.
pub fn report(op: &Op, result: &Result<Done, Failure>, cx: &App) -> (String, Hsla) {
    let t = t(cx);
    let theme = cx.theme();
    match result {
        Ok(done) => (
            match done {
                Done::Stashed => t.stashed.to_owned(),
                Done::NothingToStash => t.nothing_to_stash.to_owned(),
                Done::Applied => t.stash_applied.to_owned(),
                Done::Popped => t.stash_popped.to_owned(),
                Done::Dropped => t.stash_dropped.to_owned(),
            },
            theme.muted_foreground,
        ),
        Err(failure) => (
            match failure {
                Failure::Conflicts => {
                    let kept = matches!(op, Op::Entry(Action::Pop, _));
                    (t.stash_conflicts)(kept)
                }
                Failure::WouldOverwrite(files) => (t.stash_would_overwrite)(&files.join(", ")),
                Failure::Gone => t.stash_gone.to_owned(),
                Failure::Other(said) => (t.stash_failed)(said),
            },
            if *failure == Failure::Conflicts {
                theme.warning
            } else {
                theme.danger
            },
        ),
    }
}

/// What a stash's row and the Changes tab call it.
pub fn title(entry: &Stash, cx: &App) -> String {
    if entry.untitled {
        (t(cx).stash_untitled)(&entry.message)
    } else {
        entry.message.clone()
    }
}

/// Why a stash command cannot run, as a tooltip says it.
pub fn blocked_text(reason: Blocked, cx: &App) -> &'static str {
    let t = t(cx);
    match reason {
        Blocked::Remote => t.stash_remote,
        Blocked::NoGit => t.git_cli_none,
        Blocked::NotRepo => t.stash_not_repo,
        Blocked::Busy => t.stash_busy,
        Blocked::NoChanges => t.nothing_to_stash,
        Blocked::Unsettled(reason) => crate::git_actions::reason_text(reason, cx),
    }
}
