//! Where palettes and dialogs open and how they look, as upstream's do.
//!
//! Ported from `CommandDialogViewport` and `CommandDialogPopup` in
//! `upstream/apps/web/src/components/ui/command.tsx` and from
//! `dialog-styles.ts` beside it. Both are placed against the whole window,
//! fade in over the backdrop, and close when it is clicked.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::{AlertDialog, Dialog, DialogEntrance, DialogFooter};
use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;

/// The corners of palettes and dialogs, `rounded-2xl`.
const RADIUS: f32 = 16.;
/// A dialog's widest, `max-w-lg`.
const DIALOG_WIDTH: f32 = 512.;
/// The space around a dialog's title, body and footer, the kit's own.
const DIALOG_PADDING: Pixels = px(16.);
/// The room a dialog's body keeps above and below what it holds, and a
/// scrolled form on every side. Both clip what leaves their edges, and the
/// kit draws a focused field's ring 3px outside the field.
const RING_ROOM: Pixels = px(4.);
/// A palette's widest, `max-w-xl`.
const PALETTE_WIDTH: f32 = 576.;
/// A palette's tallest, `max-h-105`, its field and list together.
const PALETTE_MAX_HEIGHT: f32 = 420.;
/// How strongly the backdrop covers the window, in either theme. Upstream's
/// `dialog-backdrop` is at 60% in light and 64% in dark over a 4px blur. GPUI
/// cannot blur what it drew, so tern's is strong enough to fade the text
/// behind it to a hint of the layout.
pub const BACKDROP_OPACITY: f32 = 0.9;
/// The search field over a palette's list.
const PALETTE_FIELD_HEIGHT: f32 = 36.;
/// A row of key hints under a palette's list.
pub const PALETTE_FOOTER_HEIGHT: f32 = 37.;

/// Where a palette's top sits in a window `height` tall: a quarter of the way
/// down, higher when the window is short, never under the title bar.
fn palette_top(height: Pixels) -> Pixels {
    let vh = height / 100.;
    (vh * 25.)
        .min(vh * 90. - px(PALETTE_MAX_HEIGHT))
        .max(vh * 10.)
        .max(px(crate::look::TOP_BAR_HEIGHT + 8.))
}

/// `dialog` as a palette: centered on the window, a quarter of the way down.
pub fn palette(dialog: Dialog, window: &Window, cx: &App) -> Dialog {
    dialog
        .w(px(PALETTE_WIDTH))
        .margin_top(palette_top(window.viewport_size().height))
        .entrance(DialogEntrance::Fade)
        .close_button(false)
        .p_0()
        .min_h(px(0.))
        .rounded(px(RADIUS))
        .bg(cx.theme().popover)
}

/// How tall a palette's list may grow in `window`: the palette stays within
/// its tallest and keeps a tenth of the window free below it.
pub fn palette_list_height(window: &Window, footer: bool) -> Pixels {
    let height = window.viewport_size().height;
    let room = (height - palette_top(height) - height / 10.).min(px(PALETTE_MAX_HEIGHT));
    let footer = if footer {
        px(PALETTE_FOOTER_HEIGHT)
    } else {
        px(0.)
    };
    (room - px(PALETTE_FIELD_HEIGHT) - footer).max(px(80.))
}

/// `content` that fills a palette, a dialog or a page's panel from edge to
/// edge, without a fill of its own, so the surface's rounded fill shows
/// through. GPUI clips a child to its parent's rectangle, not to its rounded
/// corners, so a child's own fill would draw a square past each corner.
pub fn unfilled<E: Styled>(content: E) -> E {
    content.bg(transparent_black())
}

/// `dialog` centered on the window both ways, fading in, with `title` over
/// `body`.
///
/// The kit's dialog clips its body, so a body gets [`RING_ROOM`] here: the
/// focus ring of a field at its top or bottom shows whole. The room comes out
/// of the gaps to the title and the footer, so nothing moves. All a dialog
/// holds goes in `body`, since a child added to the result has no such room.
pub fn dialog(dialog: Dialog, title: impl IntoElement, body: impl IntoElement, cx: &App) -> Dialog {
    dialog_padding(dialog, DIALOG_PADDING, true, cx)
        .centered()
        .w(px(DIALOG_WIDTH))
        .entrance(DialogEntrance::Fade)
        .rounded(px(RADIUS))
        .bg(cx.theme().popover)
        .title(div().mb(-RING_ROOM).child(title))
        .child(div().py(RING_ROOM).child(body))
}

/// A dialog from [`dialog`] with a `padding` of its own, or with no `footer`.
/// Setting only the padding would leave the body's [`RING_ROOM`] on top of it.
pub fn dialog_padding(
    dialog: Dialog,
    padding: impl Into<AbsoluteLength>,
    footer: bool,
    cx: &App,
) -> Dialog {
    let padding = padding.into();
    // What follows the body, the gap to the footer or the dialog's own edge,
    // gives the body its room.
    let after_body = padding.to_pixels(cx.theme().font_size) - RING_ROOM;
    let dialog = dialog.p(padding).gap(after_body);
    if footer {
        dialog
    } else {
        dialog.pb(after_body)
    }
}

/// `alert` placed and shown as [`dialog`] does.
pub fn alert(alert: AlertDialog, cx: &App) -> AlertDialog {
    alert
        .centered()
        .width(px(DIALOG_WIDTH))
        .entrance(DialogEntrance::Fade)
        .rounded(px(RADIUS))
        .bg(cx.theme().popover)
}

/// Scroll only the fields, leaving the footer visible.
pub fn form_body(
    id: impl Into<ElementId>,
    fields: impl IntoIterator<Item = AnyElement>,
    window: &Window,
) -> AnyElement {
    v_flex()
        .id(id)
        .max_h(window.viewport_size().height * 0.7)
        .overflow_y_scroll()
        // Leave room for the focus ring without shifting the fields.
        .m(-RING_ROOM)
        .p(RING_ROOM)
        .gap_3()
        .children(fields)
        .into_any_element()
}

/// A short error fits beside the buttons. Longer messages wrap in the space left over.
pub fn form_footer(
    error: Option<SharedString>,
    cancel: &'static str,
    confirm: Button,
    cx: &App,
) -> DialogFooter {
    DialogFooter::new()
        .w_full()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(cx.theme().danger)
                .children(error),
        )
        .child(
            DialogFooter::new()
                .flex_shrink_0()
                .child(dialog_cancel(cancel))
                .child(confirm),
        )
}

/// Covers the window behind palettes, dialogs, viewers and the Usage page with
/// its own background, as upstream's backdrop does, at [`BACKDROP_OPACITY`]. A
/// custom theme's own overlay stays. Called after each theme change.
pub fn apply_backdrop(cx: &mut App) {
    if crate::theme::has_custom_overlay(cx) {
        return;
    }
    let theme = Theme::global_mut(cx);
    theme.overlay = theme.background.opacity(BACKDROP_OPACITY);
}

/// The Cancel button of a dialog's footer: outlined and as small as the
/// action beside it, as an alert's Cancel is. gpui-component's
/// `DialogClose` stretches across the footer instead.
pub fn dialog_cancel(label: &'static str) -> Button {
    Button::new("dialog-cancel")
        .outline()
        .label(label)
        .on_click(|_, window, cx| window.close_dialog(cx))
}

#[cfg(test)]
mod tests;
