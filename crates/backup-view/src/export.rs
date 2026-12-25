//! The export: what to take along, the button, and what came of it.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_backup::{Part, size};
use tern_protocol::backup::{BackupExported, BackupSection};
use tern_ui::look::Spinner;

use crate::parts::{heading, list, mono, muted, problem};
use crate::text::t;
use crate::{BackupView, Exporting, Fold};

impl BackupView {
    pub(crate) fn render_export(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let half = v_flex()
            .w_full()
            .child(heading(t.export, t.export_help, cx));
        let survey = match &self.survey {
            None => {
                let reading = h_flex()
                    .gap_2()
                    .child(Spinner::new().small())
                    .child(muted(cx).child(t.reading));
                return half.child(reading).into_any_element();
            }
            Some(Err(failed)) => return half.child(problem(failed, cx)).into_any_element(),
            Some(Ok(survey)) => survey,
        };
        let chosen = self.chosen.clone().unwrap_or_default();
        let running = matches!(self.exporting, Exporting::Running);
        let waits = survey.running_threads > 0 && chosen.has(Part::Section(BackupSection::Chats));
        let parts = tern_backup::parts(survey);
        let total: u64 = (parts.iter())
            .filter(|(part, _)| chosen.has(*part))
            .map(|(_, size)| size.bytes)
            .sum();
        let threads = survey.running_threads;
        let button = Button::new("backup-export")
            .primary()
            .small()
            .label(if running {
                t.exporting
            } else {
                t.export_button
            })
            .loading(running)
            .disabled(chosen.is_empty() || !self.app.connected(cx))
            .on_click(cx.listener(|this, _, _, cx| this.export(cx)));
        let result = match &self.exporting {
            Exporting::Done(exported) => Some(self.render_exported(exported, cx)),
            Exporting::Failed(failed) => Some(problem(failed, cx)),
            Exporting::Idle | Exporting::Running => None,
        };
        half.child(list(
            "export",
            parts,
            |part| chosen.has(part),
            !running,
            Self::choose_export,
            cx,
        ))
        .child(
            h_flex()
                .w_full()
                .justify_end()
                .gap_3()
                .pt_3()
                .children(waits.then(|| {
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(cx.theme().warning)
                        .child((t.threads_running)(threads))
                }))
                .child(muted(cx).child(size(total)))
                .child(button),
        )
        .children(result.map(|result| div().w_full().pt_3().child(result)))
        .into_any_element()
    }

    fn render_exported(&self, exported: &BackupExported, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let path = std::path::PathBuf::from(&exported.path);
        let left = &exported.left_out;
        let listed = |cx: &mut Context<Self>| {
            let rows = left.iter().map(|left| {
                v_flex()
                    .w_full()
                    .child(mono(cx).child(left.path.clone()))
                    .child(muted(cx).child(t.left(left.reason)))
            });
            v_flex()
                .id("backup-left-out-list")
                .w_full()
                .max_h(px(240.))
                .overflow_y_scroll()
                .gap_2()
                .pl_6()
                .children(rows)
        };
        let label = (t.left_out)(left.len());
        let left = (!left.is_empty()).then(|| self.render_fold(Fold::LeftOut, label, listed, cx));
        v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_xs().child((t.exported)(&size(exported.bytes))))
                            .child(
                                mono(cx)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(tern_core::dirs::shown(&path)),
                            ),
                    )
                    .child(
                        Button::new("backup-reveal")
                            .outline()
                            .small()
                            .label(t.reveal)
                            .on_click(move |_, _, cx| cx.reveal_path(&path)),
                    ),
            )
            .children(left)
            .into_any_element()
    }
}
