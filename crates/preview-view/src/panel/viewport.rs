//! The size and appearance an agent gave the page: a bar that says so, with a
//! button that takes them back, and the page drawn at that size.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::*;
use tern_protocol::preview_automation::{ColorScheme, Viewport};

use super::PreviewPanel;
use crate::text::t;

/// How much smaller a page `size` wide and tall is drawn to fit in `pane`. It
/// is never drawn larger.
pub(super) fn fit(size: (u32, u32), pane: Size<Pixels>) -> f32 {
    let (width, height) = (size.0 as f32, size.1 as f32);
    let scale = (f32::from(pane.width) / width).min(f32::from(pane.height) / height);
    if scale > 0. { scale.min(1.) } else { 1. }
}

impl PreviewPanel {
    /// The bar under the address, while the page is not as the user would have it.
    pub(super) fn render_overrides(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = t(cx);
        let size = self
            .viewport
            .size()
            .map(|(width, height)| format!("{width} × {height}"));
        let scheme = match self.color_scheme {
            ColorScheme::System => None,
            ColorScheme::Light => Some(t.light_page.to_owned()),
            ColorScheme::Dark => Some(t.dark_page.to_owned()),
        };
        let said: Vec<String> = size.into_iter().chain(scheme).collect();
        if said.is_empty() {
            return None;
        }
        let theme = cx.theme();
        Some(
            h_flex()
                .flex_none()
                .h_8()
                .px_3()
                .gap_2()
                .items_center()
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(div().flex_1().min_w_0().truncate().child(said.join(", ")))
                .child(
                    Button::new("preview-reset-page")
                        .ghost()
                        .xsmall()
                        .label(t.reset_page)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_viewport(Viewport::Fill, cx);
                            this.set_color_scheme(ColorScheme::System, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    /// `page` at the size the tab has for it, all of it in view.
    pub(super) fn framed(&self, page: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let Some(size) = self.viewport.size() else {
            self.session.borrow_mut().set_viewport(None, 1.);
            return page;
        };
        let scale = fit(size, self.pane.get());
        self.session
            .borrow_mut()
            .set_viewport(Some(size), f64::from(scale));
        let (pane, panel) = (self.pane.clone(), cx.entity_id());
        div()
            .relative()
            .flex()
            .size_full()
            .items_center()
            .justify_center()
            .bg(cx.theme().muted)
            .child(measure(pane, panel))
            .child(
                div()
                    .flex_none()
                    .w(px(size.0 as f32 * scale))
                    .h(px(size.1 as f32 * scale))
                    .child(page),
            )
            .into_any_element()
    }
}

/// Notes the room the page has, and draws the tab again when it changes.
fn measure(pane: Rc<Cell<Size<Pixels>>>, panel: EntityId) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            if pane.replace(bounds.size) != bounds.size {
                cx.defer(move |cx| cx.notify(panel));
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Size, px, size};

    use super::fit;

    #[test]
    fn a_page_shrinks_to_fit_and_never_grows() {
        let pane = size(px(500.), px(800.));
        assert_eq!(fit((390, 780), pane), 1.);
        assert_eq!(fit((1000, 800), pane), 0.5);
        assert_eq!(fit((500, 1600), pane), 0.5);
        // Before the tab is laid out.
        assert_eq!(fit((390, 844), Size::default()), 1.);
    }
}
