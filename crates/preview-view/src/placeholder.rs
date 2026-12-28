//! What shows in the place of a page that is on its way, or that did not
//! load. The rows of the conversation, the page over the whole window and the
//! browser tab draw it over the page's place, where it takes no room and no
//! pointer.

use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::look::{self, Spinner};

use crate::frame::Picture;
use crate::text::t;

/// How long a page is in view without showing before its place says that it
/// is on its way, so nothing flashes where the reader scrolls past pages that
/// are nearly ready.
const SHOWS_AFTER: Duration = Duration::from_millis(200);
/// The least of a tall place that the spinner is centered in, so it stays
/// inside as only the place's edge is in view.
const LEAST: Pixels = px(80.);
const SPINNER: Pixels = px(20.);

/// Shows over the element it is a child of. A page that gets a web view while
/// it loads keeps its `key`, so what shows goes on as it was.
pub struct Placeholder {
    key: SharedString,
    outlined: bool,
    picture: Option<Picture>,
    failed: Option<(SharedString, Option<Button>)>,
}

impl Placeholder {
    pub fn new(key: impl Into<SharedString>) -> Self {
        Self {
            key: key.into(),
            outlined: false,
            picture: None,
            failed: None,
        }
    }

    /// Draws the composer's outline around the page's place. The card over the
    /// whole window and the browser tab have an edge of their own.
    pub fn outlined(mut self) -> Self {
        self.outlined = true;
        self
    }

    /// Leaves the place to `picture` where that fits.
    pub(crate) fn behind(mut self, picture: Option<Picture>) -> Self {
        self.picture = picture;
        self
    }

    /// Says why the page did not load. Only offer a retry if the host can load it.
    pub(crate) fn failed(
        mut self,
        why: impl Into<SharedString>,
        again: impl Into<Option<Button>>,
    ) -> Self {
        self.failed = Some((why.into(), again.into()));
        self
    }

    /// Draws it for a page at `place`, unless that is out of view, where a
    /// spinner would keep the window drawing.
    fn draw(self, place: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        let pane = window.content_mask().bounds;
        let pictured = (self.picture.as_ref()).is_some_and(|picture| picture.fits_size(place.size));
        if pictured || !place.intersects(&pane) {
            return None;
        }
        // Kept for as long as each frame draws it.
        let late = window.use_keyed_state(self.key.clone(), cx, |_, cx| {
            cx.spawn(async move |late, cx| {
                cx.background_executor().timer(SHOWS_AFTER).await;
                // This only fails once the page shows.
                let _ = late.update(cx, |late, cx| {
                    *late = true;
                    cx.notify();
                });
            })
            .detach();
            false
        });
        // Words show at once, and the outline around them stays as the page
        // loads again.
        let failed = self.failed.is_some();
        let shows = late.update(cx, |late, _| {
            *late |= failed;
            *late
        });
        if !shows {
            return None;
        }
        let (top, height) = centered_in(place, pane);
        let theme = cx.theme();
        let outline = div()
            .absolute()
            .inset_0()
            .rounded(px(look::RADIUS_COMPOSER))
            .border_1()
            .border_color(theme.input)
            .debug_selector(|| "page-outline".into());
        let mark = v_flex()
            .absolute()
            .left_0()
            .right_0()
            .top(top)
            .h(height)
            .px_4()
            .items_center()
            .justify_center()
            .text_xs()
            .text_center()
            .text_color(theme.muted_foreground);
        let mut drawn = div()
            .size_full()
            .when(self.outlined, |drawn| drawn.child(outline))
            .child(mark.child(self.mark(cx)))
            .into_any_element();
        let room = place.size.map(AvailableSpace::Definite);
        drawn.prepaint_as_root(place.origin, room, window, cx);
        Some(drawn)
    }

    /// The spinner, or the words.
    fn mark(self, cx: &App) -> AnyElement {
        let mark = v_flex().max_w_full().gap_2().items_center();
        if let Some((why, again)) = self.failed {
            return mark.child(why).children(again).into_any_element();
        }
        let color = cx.theme().muted_foreground;
        let spinner = Spinner::new().with_size(SPINNER).color(color);
        mark.id(self.key)
            .role(Role::ProgressIndicator)
            .aria_label(t(cx).page_loading)
            .debug_selector(|| "page-loading".into())
            .child(spinner)
            .into_any_element()
    }
}

impl IntoElement for Placeholder {
    type Element = Canvas<Option<AnyElement>>;

    fn into_element(self) -> Self::Element {
        canvas(
            move |place, window, cx| self.draw(place, window, cx),
            |_, drawn, window, cx| {
                if let Some(mut drawn) = drawn {
                    drawn.paint(window, cx);
                }
            },
        )
        .absolute()
        .inset_0()
    }
}

/// The part of `place` its spinner or words are centered in, from its top and
/// how tall: all of it, or what `pane` shows of one taller than itself, whose
/// middle may be far out of view.
fn centered_in(place: Bounds<Pixels>, pane: Bounds<Pixels>) -> (Pixels, Pixels) {
    let whole = place.size.height;
    if whole <= pane.size.height {
        return (px(0.), whole);
    }
    let seen = place.intersect(&pane);
    let height = seen.size.height.max(LEAST).min(whole);
    ((seen.top() - place.top()).min(whole - height), height)
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, point, px, size};

    #[test]
    fn a_page_taller_than_the_pane_has_its_spinner_in_the_part_in_view() {
        let at = |top, height| Bounds::new(point(px(0.), px(top)), size(px(600.), px(height)));
        for (top, height, centered) in [
            // One that fits, cut off at the top and at the end.
            (-200., 300., (0., 300.)),
            (400., 300., (0., 300.)),
            // The top, the middle and the end of a taller one.
            (150., 3_000., (0., 300.)),
            (-950., 3_000., (1_000., 400.)),
            (-2_750., 3_000., (2_800., 200.)),
            // Only an edge of it, which the spinner stays inside.
            (440., 3_000., (0., 80.)),
            (-2_940., 3_000., (2_920., 80.)),
        ] {
            let (from, tall) = super::centered_in(at(top, height), at(50., 400.));
            assert_eq!((f32::from(from), f32::from(tall)), centered, "{top}");
        }
    }
}
