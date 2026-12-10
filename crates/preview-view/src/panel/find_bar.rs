//! The find bar, as upstream's `PreviewFindBar`: the query, the match it is
//! on out of how many, previous and next, and close. Like upstream's it
//! floats over the page's top right corner, where the window draws tern
//! over the page ([`crate::host::COMPOSITED`]). Where the page would cover
//! it, it is a row of its own over the page.

use gpui_kit::component::input::{self, Input};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_ui::look::{self, Lucide};

use super::PreviewPanel;
use crate::text::t;

/// The floating bar's widest, upstream's `22rem`.
const WIDTH: Pixels = px(352.);

impl PreviewPanel {
    /// The bar over the page, or none when it floats ([`Self::floating_find_bar`]).
    pub(super) fn render_find_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if crate::host::COMPOSITED {
            return None;
        }
        let theme = cx.theme();
        let (border, background) = (theme.border, theme.background);
        let bar = self.find_bar_row(cx);
        Some(
            div()
                .flex_none()
                .border_b_1()
                .border_color(border)
                .bg(background)
                .child(bar)
                .into_any_element(),
        )
    }

    /// The bar as a card over the page's top right corner, when it floats.
    pub(super) fn floating_find_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !crate::host::COMPOSITED {
            return None;
        }
        let bar = self.find_bar_row(cx);
        let theme = cx.theme();
        Some(
            h_flex()
                .absolute()
                .top_3()
                .left_3()
                .right_3()
                .justify_end()
                .child(
                    div()
                        .w_full()
                        .max_w(WIDTH)
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .shadow_lg()
                        // A press on the card stays on it, not the page.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(bar),
                )
                .into_any_element(),
        )
    }

    fn find_bar_row(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let session = self.session.borrow();
        let find = session.find();
        let label = find.label().unwrap_or_default();
        let no_results = find.no_results();
        let can_step = find.can_step();
        drop(session);
        let step = |id: &'static str, icon: Lucide, tooltip: &'static str, forward: bool| {
            look::row_icon_button(id, icon, tooltip)
                .disabled(!can_step)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let marks = this.marks(cx);
                    this.session.borrow_mut().step(forward, &marks);
                    cx.notify();
                }))
        };
        let previous = step(
            "preview-find-previous",
            Lucide::ChevronUp,
            t.previous_match,
            false,
        );
        let next = step("preview-find-next", Lucide::ChevronDown, t.next_match, true);
        let close = look::row_icon_button("preview-find-close", Lucide::X, t.close_find)
            .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx)));
        let theme = cx.theme();
        h_flex()
            .id("preview-find-bar")
            .h(px(36.))
            .pl_3()
            .pr_1()
            .gap_1()
            .items_center()
            .capture_action(cx.listener(|this, _: &input::Escape, window, cx| {
                cx.stop_propagation();
                this.close_find(window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .child(Input::new(&self.find_input).appearance(false).small()),
            )
            .child(
                div()
                    .min_w_10()
                    .text_center()
                    .text_xs()
                    .text_color(if no_results {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(label),
            )
            .child(previous)
            .child(next)
            .child(close)
            .into_any_element()
    }
}
