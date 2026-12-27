//! The card over the update's button that tells of the update without the
//! pointer on it. It lies over the end of the list and lays out nothing beside
//! it, so the sidebar does not move as it comes and goes. It takes the clicks
//! on it alone and no focus.

use std::f32::consts::FRAC_1_SQRT_2;

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::look;

/// The widest it gets. It is as wide as what it says takes, and wraps that in
/// a narrower sidebar.
const MAX_WIDTH: f32 = 280.;
/// The room to the sidebar's edges, as the update's button has on the right,
/// so the two end on one line.
const EDGE: f32 = 4.;
/// The room to what is under it, which the arrow takes.
const GAP: f32 = 6.;
/// The arrow's width at the card, which puts its sides at 45 degrees.
const ARROW: f32 = 2. * GAP;
/// The card's border, which goes on around the arrow.
const BORDER: f32 = 1.;
/// From the card's right end to the middle of the button, which is 32px.
const BUTTON_CENTER: f32 = 16.;

/// The card with `content`, for the `relative()` line of the servers over the
/// row that has the button. It covers that line and what is above, and stays
/// off what is between the two. `points` draws the arrow to the button, for
/// when nothing is.
pub(super) fn over_the_button(content: AnyElement, points: bool, cx: &App) -> Div {
    let theme = cx.theme();
    let card = div()
        .debug_selector(|| "sidebar-callout".into())
        .occlude()
        .rounded(px(look::RADIUS_LG))
        .border(px(BORDER))
        .border_color(theme.border)
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .shadow_md()
        .child(content);
    // Beside the card and not in it: a border is painted over what its element
    // holds, and the card's would cross the arrow.
    let card = div()
        .relative()
        .min_w_0()
        .max_w(px(MAX_WIDTH))
        .child(card)
        .when(points, |place| place.child(arrow(cx)));
    h_flex()
        .absolute()
        // The line is 18px in from the sidebar on the left and 8px on the
        // right, and 4px over the row.
        .left(px(EDGE - 18.))
        .right(px(EDGE - 8.))
        .bottom(px(GAP - 4.))
        .justify_end()
        .child(card)
}

/// The arrow under the card, in one shape with it: it opens the card's border
/// where it starts, and its own takes over there.
fn arrow(cx: &App) -> impl IntoElement {
    let (inside, border) = (cx.theme().popover, cx.theme().border);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let middle = bounds.center().x;
            // From the middle of the arrow, and down from the inner edge of
            // the card's border.
            let at = |x: f32, y: f32| point(middle + px(x), bounds.top() + px(y));
            // Half of the border, measured across a side of the arrow.
            let half = BORDER * FRAC_1_SQRT_2;
            // The two borders meet on the line between these on each side, so
            // neither lies over the other, which would show as a dot.
            let inner = ARROW / 2. - half;
            let outer = ARROW / 2. + half - BORDER;
            let tip = at(0., GAP + half);
            let fill = [
                // Past the border, for a display that draws it thicker.
                at(-inner, -BORDER),
                at(-inner, 0.),
                at(-outer, BORDER),
                tip,
                at(outer, BORDER),
                at(inner, 0.),
                at(inner, -BORDER),
            ];
            let edge = [
                at(-inner, 0.),
                at(-outer, BORDER),
                tip,
                at(outer, BORDER),
                at(inner, 0.),
                at(0., GAP - half),
            ];
            for (corners, color) in [(&fill[..], inside), (&edge[..], border)] {
                let mut path = PathBuilder::fill();
                path.add_polygon(corners, true);
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .absolute()
    .right(px(BUTTON_CENTER - ARROW / 2.))
    .bottom(px(BORDER - GAP))
    .w(px(ARROW))
    .h(px(GAP))
}
