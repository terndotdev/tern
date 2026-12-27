//! What a page asks with `alert`, `confirm` or `prompt`: a card over the page,
//! which waits until the user or an agent answers.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::preview_automation::DialogKind;

use super::PreviewPanel;
use crate::text::t;

const WIDTH: Pixels = px(400.);

impl PreviewPanel {
    /// The card, in front of the page where the window draws tern over it and
    /// a row above the page elsewhere.
    pub(super) fn render_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let asked = self.session.borrow().dialog().cloned();
        if asked != self.dialog {
            self.dialog.clone_from(&asked);
            let value = asked
                .as_ref()
                .map(|dialog| dialog.default_value.clone())
                .unwrap_or_default();
            self.dialog_input
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }
        let dialog = asked?;
        let t = t(cx);
        let address = self.session.borrow().address();
        let site = url::Url::parse(&address)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or(address);
        let theme = cx.theme();
        let card = v_flex()
            .w_full()
            .max_w(WIDTH)
            .p_4()
            .gap_3()
            .rounded(theme.radius_lg)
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
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.answer_dialog(false, None, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("preview-dialog-accept")
                            .primary()
                            .small()
                            .label(t.accept)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let text = this.dialog_input.read(cx).value().to_string();
                                this.answer_dialog(true, Some(text), cx);
                            })),
                    ),
            );
        let place = h_flex().justify_center().p_3();
        Some(if crate::host::COMPOSITED {
            place
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .child(card.shadow_lg())
                .into_any_element()
        } else {
            place.flex_none().child(card).into_any_element()
        })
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
        self.start_idle_timer(cx);
        cx.notify();
        answered
    }
}
