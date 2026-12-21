//! Where palettes and dialogs open and how they look, as upstream's do.
//!
//! Ported from `CommandDialogViewport` and `CommandDialogPopup` in
//! `upstream/apps/web/src/components/ui/command.tsx` and from
//! `dialog-styles.ts` beside it. Both are placed against the whole window,
//! fade in over a dimmed backdrop, and close when it is clicked.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::{AlertDialog, Dialog, DialogEntrance};
use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;

/// The corners of palettes and dialogs, `rounded-2xl`.
const RADIUS: f32 = 16.;
/// A dialog's widest, `max-w-lg`.
const DIALOG_WIDTH: f32 = 512.;
/// A palette's widest, `max-w-xl`.
const PALETTE_WIDTH: f32 = 576.;
/// A palette's tallest, `max-h-105`, its field and list together.
const PALETTE_MAX_HEIGHT: f32 = 420.;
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

/// `dialog` centered on the window both ways, fading in.
pub fn dialog(dialog: Dialog, cx: &App) -> Dialog {
    dialog
        .centered()
        .w(px(DIALOG_WIDTH))
        .entrance(DialogEntrance::Fade)
        .rounded(px(RADIUS))
        .bg(cx.theme().popover)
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

/// The body of a form in a [`dialog`]: `fields` scroll within the window,
/// and `error` stays below them, over the dialog's buttons, so it shows
/// however far the fields are scrolled. The error keeps a line's room while
/// there is none, so the dialog keeps its height as a one-line error comes
/// and goes.
pub fn form_body(
    id: impl Into<ElementId>,
    fields: impl IntoIterator<Item = AnyElement>,
    error: Option<SharedString>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    v_flex()
        .gap_3()
        .child(
            v_flex()
                .id(id)
                .max_h(window.viewport_size().height * 0.7)
                .overflow_y_scroll()
                // Room for a focused field's ring, which the scroll clips, with
                // the fields still lined up with the dialog's title.
                .m(px(-4.))
                .p_1()
                .gap_3()
                .children(fields),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().danger)
                // A no-break space holds the line while there is no error.
                .child(error.unwrap_or_else(|| "\u{a0}".into())),
        )
        .into_any_element()
}

/// Dims the window behind palettes and dialogs with its own background, as
/// upstream's backdrop does. Called after each theme change.
pub fn apply_backdrop(cx: &mut App) {
    if crate::theme::has_custom_overlay(cx) {
        return;
    }
    let theme = Theme::global_mut(cx);
    let alpha = if theme.is_dark() { 0.64 } else { 0.6 };
    theme.overlay = theme.background.opacity(alpha);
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
