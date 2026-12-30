//! Browser chrome, outside the page and its automation surface. Keep the
//! native child below the question even on systems where it covers GPUI.

use gpui_kit::component::button::ButtonVariants as _;
use tern_preview::access::{Question, TIMEOUT, Wants};

use super::*;

impl PreviewPanel {
    #[cfg(target_os = "linux")]
    pub(super) fn release_for_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.global::<crate::host::linux::reset::ReleaseViews>().id != self.profile() {
            return;
        }
        if self.events.is_some() && !self.is_popup() {
            self.close_popups(cx);
            self.session.borrow_mut().answer_dialog(false, None);
            self.idle.resetting = true;
            self.discard(None, cx);
        }
        if cx
            .global::<crate::host::linux::reset::ReleaseViews>()
            .restart
        {
            self.receive(HostEvent::Unavailable, window, cx);
        }
        cx.notify();
    }

    /// After a successful site-data clear. WebKitGTK retains trust in the
    /// old session even after removing its cookies. Release every view that
    /// owns it, including a blank tab and any windows opened by the page.
    pub(super) fn reload_after_site_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.global::<crate::data::SitesCleared>().0 != self.profile() {
            return;
        }
        if self.idle.resetting {
            self.idle.resetting = false;
            let target = self.session.borrow().resume_target();
            self.wake(false, window, cx);
            if let Some(target) = target {
                self.resume_page(target, window, cx);
            } else if !self.session.borrow().is_blank() {
                // A POST or blob cannot be replayed safely.
                let url = self
                    .session
                    .borrow()
                    .page_url()
                    .unwrap_or_default()
                    .to_owned();
                self.receive(
                    HostEvent::Failed {
                        url,
                        failure: tern_preview::failure::Failure::Other(t(cx).cannot_restore.into()),
                    },
                    window,
                    cx,
                );
            }
        } else if self.events.is_some() && !self.session.borrow().is_blank() {
            self.session.borrow_mut().answer_dialog(false, None);
            self.reload(window, cx);
        }
    }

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
