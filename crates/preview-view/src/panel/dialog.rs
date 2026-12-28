//! What a page asks with `alert`, `confirm` or `prompt`: a card over the page,
//! which waits until the user or an agent answers.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_preview::host::Frame;
use tern_protocol::preview_automation::DialogKind;

use super::PreviewPanel;
use crate::text::t;

const WIDTH: Pixels = px(400.);

impl PreviewPanel {
    /// The card sits over the page without changing its viewport.
    pub(super) fn render_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let asked = self.session.borrow().dialog().cloned();
        if asked != self.dialog {
            self.dialog.clone_from(&asked);
            self.sync_overlay(cx);
            let value = asked
                .as_ref()
                .map(|dialog| dialog.default_value.clone())
                .unwrap_or_default();
            self.dialog_input
                .update(cx, |input, cx| input.set_value(value, window, cx));
            if self.overlay.is_some()
                && self.shown
                && self.focus.is_focused(window)
                && asked
                    .as_ref()
                    .is_some_and(|dialog| dialog.kind == DialogKind::Prompt)
            {
                cx.on_next_frame(window, |this, window, cx| {
                    if this.shown
                        && this.focus.is_focused(window)
                        && this.session.borrow().dialog().is_some()
                    {
                        window.focus(&this.dialog_input.focus_handle(cx), cx);
                    }
                });
            }
        }
        let dialog = asked?;
        let t = t(cx);
        let address = self.session.borrow().address();
        let site = url::Url::parse(&address)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or(address);
        let theme = cx.theme();
        let radius = theme.radius_lg;
        let session = self.session.clone();
        let card = v_flex()
            .w_full()
            .max_w(WIDTH)
            .p_4()
            .gap_3()
            .rounded(theme.radius_lg)
            .when(self.shown && self.overlay.is_some(), |card| {
                card.on_prepaint(move |bounds, _, _| {
                    session.borrow_mut().clip_dialog(
                        Frame {
                            x: bounds.left().into(),
                            y: bounds.top().into(),
                            width: bounds.size.width.into(),
                            height: bounds.size.height.into(),
                        },
                        radius.into(),
                    );
                })
            })
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_sm()
            .text_color(theme.popover_foreground)
            // A press on the card stays on it, not the page.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .font_medium()
                    .child(t.page_asks.replace("{site}", &site)),
            )
            .child(
                div()
                    .id("preview-dialog-message")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .child(dialog.message.clone()),
            )
            .when(dialog.kind == DialogKind::Prompt, |card| {
                card.child(Input::new(&self.dialog_input).small())
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .when(dialog.kind != DialogKind::Alert, |row| {
                        row.child(
                            Button::new("preview-dialog-dismiss")
                                .outline()
                                .small()
                                .label(t.dismiss)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.overlay.is_some() {
                                        window.focus(&this.focus, cx);
                                    }
                                    this.answer_dialog(false, None, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("preview-dialog-accept")
                            .primary()
                            .small()
                            .label(t.accept)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.overlay.is_some() {
                                    window.focus(&this.focus, cx);
                                }
                                let text = this.dialog_input.read(cx).value().to_string();
                                this.answer_dialog(true, Some(text), cx);
                            })),
                    ),
            );
        let place = h_flex().justify_center().p_3();
        Some(
            place
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .child(card.shadow_lg())
                .into_any_element(),
        )
    }

    /// Answers the page's dialog. Says whether there was one.
    pub fn answer_dialog(
        &mut self,
        accept: bool,
        text: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let answered = self
            .session
            .borrow_mut()
            .answer_dialog(accept, text.as_deref());
        if answered && !self.idle.selected {
            // An agent can answer after the panel left the window.
            self.sync_overlay(cx);
        }
        self.start_idle_timer(cx);
        cx.notify();
        answered
    }
}
