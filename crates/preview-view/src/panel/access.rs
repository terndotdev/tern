//! Browser chrome, outside the page and its automation surface. Keep the
//! native child below the question even on systems where it covers GPUI.

use gpui_kit::component::button::ButtonVariants as _;
use tern_preview::access::{Question, TIMEOUT, Wants};

use super::*;

impl PreviewPanel {
    pub(super) fn expire_question(&self, question: &Rc<Question>, cx: &mut Context<Self>) {
        let question = Rc::downgrade(question);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TIMEOUT).await;
            if let Some(question) = question.upgrade() {
                question.cancel();
                let _ = this.update(cx, |this, cx| {
                    this.start_idle_timer(cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn decide(&mut self, question: &Question, allow: bool, cx: &mut Context<Self>) {
        if self
            .session
            .borrow_mut()
            .answer_question(question, allow)
            .is_err()
        {
            self.address_error = Some(t(cx).save_certificate_failed.into());
        }
        self.start_idle_timer(cx);
        cx.notify();
    }

    pub(super) fn render_permission(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let question = self.session.borrow().question()?.clone();
        let Wants::Permission(permission) = question.wants else {
            return None;
        };
        let denied = question.clone();
        let text = t(cx);
        let theme = cx.theme();
        Some(
            v_flex()
                .flex_shrink_0()
                .px_4()
                .py_3()
                .gap_2()
                .bg(theme.popover)
                .border_b_1()
                .border_color(theme.border)
                .text_color(theme.popover_foreground)
                .text_sm()
                .child(div().font_semibold().child(question.site.clone()))
                .child(text.permission(permission))
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(text.kept_until_quit),
                        )
                        .child(
                            Button::new("preview-deny")
                                .outline()
                                .small()
                                .label(text.deny)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.decide(&denied, false, cx)
                                })),
                        )
                        .child(
                            Button::new("preview-allow")
                                .primary()
                                .small()
                                .label(text.allow)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.decide(&question, true, cx)
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}
