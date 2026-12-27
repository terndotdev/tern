//! What the callout over the sidebar's update button says once a check finds a
//! release, so that the person learns of it without the pointer on the button.
//! It is a tooltip that comes by itself: it only tells, and the button under it
//! takes the update's step. The sidebar's footer draws the card around it and
//! puts it over the button.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_ui::look::{self, Lucide};

use crate::text::t;
use crate::updater::Offer;

#[cfg(test)]
mod tests;

/// The callout about `offer`: what happened, and the version. Its × does
/// `dismiss`.
pub fn callout(
    offer: Offer,
    cx: &App,
    dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let t = t(cx);
    let title = if offer.downloaded {
        t.callout_downloaded
    } else {
        t.callout_available
    };
    let version = SharedString::from(format!("tern {}", offer.version));
    v_flex()
        .id("updater-callout")
        .role(Role::Status)
        .aria_label(format!("{title}. {version}"))
        .gap_0p5()
        .px_3()
        .py_2()
        .child(
            h_flex()
                .items_start()
                .justify_between()
                .gap_2()
                // The × reaches into the padding, so its mark and not its
                // button ends where the text may.
                .mr(px(-4.))
                // The card is as wide as this line, which wraps only where
                // the sidebar has no room for it.
                .child(div().min_w_0().text_sm().font_medium().child(title))
                .child(
                    look::row_icon_button("updater-callout-dismiss", Lucide::X, t.callout_dismiss)
                        .accessibility_label(t.callout_dismiss)
                        .on_click(move |_, window, cx| dismiss(window, cx)),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(version),
        )
        .into_any_element()
}
