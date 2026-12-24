//! How the last import went: a line in the section, and a dialog right after
//! the restart that took it in.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::timestamps;
use tern_protocol::backup::BackupOutcome;
use tern_ui::look;

use crate::parts::muted;
use crate::text::t;

/// The section's line about the last import.
pub(crate) fn last(outcome: &BackupOutcome, cx: &App) -> AnyElement {
    let t = t(cx);
    let at = timestamps::day_aware_now(&outcome.at, tern_ui::text::locale(cx));
    let at = at.as_deref().unwrap_or(&outcome.at);
    let help = match &outcome.error {
        None => muted(cx).child((t.last_done)(at)),
        Some(error) => v_flex()
            .child(muted(cx).child((t.last_failed)(at)))
            .child(muted(cx).child(error.clone())),
    };
    let control = match outcome.error {
        None => reveal("backup-last", outcome, cx).into_any_element(),
        Some(_) => div().into_any_element(),
    };
    look::setting_row_titled(t.last, Some(help.into_any_element()), control, cx)
}

fn reveal(id: &'static str, outcome: &BackupOutcome, cx: &App) -> Button {
    let folder = PathBuf::from(&outcome.backup);
    Button::new(id)
        .outline()
        .small()
        .label(t(cx).show_backup)
        .on_click(move |_, _, cx| cx.reveal_path(&folder))
}

/// Says how the import went that this start of tern took in, or tried to.
pub fn show_taken_in(taken: Result<BackupOutcome, String>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let t = t(cx);
        let (title, body, error, done) = match &taken {
            Ok(outcome) if outcome.error.is_none() => {
                (t.done_title, t.done_body, None, Some(outcome))
            }
            Ok(outcome) => (t.failed_title, t.failed_body, outcome.error.clone(), None),
            Err(error) => (t.stuck_title, t.stuck_body, Some(error.clone()), None),
        };
        let body = v_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(look::with_code(body, cx)),
            )
            .children(error.map(|error| muted(cx).child(error)));
        tern_ui::surfaces::dialog(dialog, title, body, cx).footer(
            DialogFooter::new()
                .children(done.map(|outcome| reveal("backup-taken-in", outcome, cx)))
                .child(
                    Button::new("backup-ok")
                        .primary()
                        .small()
                        .label(t.ok)
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
        )
    });
}
