//! The import's half of the section: the button that opens a backup file, and
//! one that waits for the restart. What an opened file holds is in its dialog
//! ([`crate::preview`]).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;

use crate::parts::{heading, problem};
use crate::text::t;
use crate::{BackupView, Importing, Problem};

impl BackupView {
    pub(crate) fn render_import(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let busy = matches!(self.importing, Importing::Opening);
        let open = h_flex().w_full().child(
            Button::new("backup-open")
                .outline()
                .small()
                .label(if busy { t.opening } else { t.open })
                .loading(busy)
                .disabled(!self.app.connected(cx))
                .on_click(cx.listener(|this, _, window, cx| this.open_file(window, cx))),
        );
        let body = match &self.importing {
            Importing::Idle | Importing::Opening => open.into_any_element(),
            Importing::Failed(failed) => v_flex()
                .w_full()
                .gap_3()
                .child(open)
                .child(problem(failed, cx))
                .into_any_element(),
            Importing::Staged { problem, .. } => staged(problem.as_ref(), cx),
        };
        v_flex()
            .w_full()
            .child(heading(t.import, t.import_help, cx))
            .child(body)
            .into_any_element()
    }
}

fn staged(failed: Option<&Problem>, cx: &mut Context<BackupView>) -> AnyElement {
    let t = t(cx);
    v_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(div().flex_1().min_w_0().text_sm().child(t.staged))
                .child(
                    Button::new("backup-discard")
                        .outline()
                        .small()
                        .label(t.cancel)
                        .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
                )
                .child(
                    Button::new("backup-restart")
                        .primary()
                        .small()
                        .label(t.restart)
                        .on_click(cx.listener(|this, _, _, cx| this.app.clone().restart(cx))),
                ),
        )
        .children(failed.map(|failed| problem(failed, cx)))
        .into_any_element()
}
