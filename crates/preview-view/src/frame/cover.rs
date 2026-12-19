//! The picture a page moves under.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;
use tern_preview::host::{Frame, Still};
use tokio::sync::oneshot;

use super::PageFrame;

/// How long a page keeps still before it shows itself again.
const SETTLE: Duration = Duration::from_millis(120);
/// How long a picture stands in for a page that still moves, so one that moves
/// for long, as under an answer being written, is never far behind itself.
const STALE: Duration = Duration::from_millis(250);
/// How far past what is in view a picture reaches, in points. A picture that
/// held all of a tall page would be more than a screen can draw.
const MARGIN: f32 = 1_500.;

#[derive(Default)]
pub(super) struct Cover {
    /// Where the page was last laid out.
    at: Option<Point<Pixels>>,
    /// Ends the cover once the page keeps still.
    moving: Option<Task<()>>,
    /// Waits for a picture.
    taking: Option<Task<()>>,
    /// Where in the frame the picture goes, the picture, and when it was
    /// taken: the last one, kept once the page keeps still, so the page can
    /// stand in for itself when it gets a web view again.
    picture: Option<(Bounds<Pixels>, Arc<RenderImage>, Instant)>,
    /// Whether the picture is drawn over the page, while it moves.
    shown: bool,
    /// Whether the page is to be pictured once it keeps still: it was drawn
    /// or came to rest since it last was.
    pub(super) wanted: bool,
}

impl Cover {
    /// The picture to draw over the page, while it moves.
    pub(super) fn picture(&self) -> Option<(Bounds<Pixels>, Arc<RenderImage>)> {
        self.shown.then(|| self.last()).flatten()
    }

    /// The last picture taken, drawn or not.
    pub(super) fn last(&self) -> Option<(Bounds<Pixels>, Arc<RenderImage>)> {
        self.picture
            .as_ref()
            .map(|(place, image, _)| (*place, image.clone()))
    }

    pub(super) fn release(&mut self, cx: &mut App) {
        if let Some((_, image, _)) = self.picture.take() {
            cx.drop_image(image, None);
        }
    }

    fn replace(
        &mut self,
        picture: Option<(Bounds<Pixels>, Arc<RenderImage>, Instant)>,
        window: &mut Window,
    ) {
        self.shown = picture.is_some();
        if let Some((_, old, _)) = std::mem::replace(&mut self.picture, picture) {
            // One the window never drew is not there to drop.
            let _ = window.drop_image(old);
        }
    }
}

impl PageFrame {
    /// Covers the page when `bounds` is elsewhere than it was.
    pub(super) fn follow_move(
        &mut self,
        bounds: Bounds<Pixels>,
        shows: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.cover.at.replace(bounds.origin);
        if before.is_none_or(|before| before == bounds.origin) {
            // A page that keeps still is pictured once it is drawn and each
            // time it comes to rest, so a picture of it as it is now stands in
            // for it if it lets its web view go before it moves again.
            if self.cover.wanted && self.cover.taking.is_none() {
                self.cover.wanted = false;
                self.keep_picture(bounds, shows, window, cx);
            }
            return;
        }
        self.cover.moving = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update_in(cx, |this, _, cx| {
                (this.cover.moving, this.cover.taking) = (None, None);
                this.cover.shown = false;
                this.cover.wanted = true;
                cx.notify();
            });
        }));
        let fresh = self.cover.shown
            && self
                .cover
                .picture
                .as_ref()
                .is_some_and(|(_, _, taken)| taken.elapsed() < STALE);
        if fresh || self.cover.taking.is_some() {
            return;
        }
        let Some(place) = part(bounds, shows) else {
            return;
        };
        let (answer, answered) = oneshot::channel();
        self.view.borrow_mut().still(
            Frame {
                x: 0.,
                y: f32::from(place.origin.y) / self.zoom,
                width: f32::from(place.size.width) / self.zoom,
                height: f32::from(place.size.height) / self.zoom,
            },
            answer,
        );
        self.cover.taking = Some(cx.spawn_in(window, async move |this, cx| {
            // Without a picture the page moves by itself.
            let still = answered.await.ok().and_then(Result::ok).and_then(image);
            let _ = this.update_in(cx, |this, window, cx| {
                this.cover.taking = None;
                if let Some(still) = still {
                    let picture = (place, still, Instant::now());
                    this.cover.replace(Some(picture), window);
                    cx.notify();
                }
            });
        }));
    }
}

impl PageFrame {
    /// Takes a picture of the page as it keeps still, which is drawn only if
    /// the page moves by the time it comes.
    fn keep_picture(
        &mut self,
        bounds: Bounds<Pixels>,
        shows: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = part(bounds, shows) else {
            return;
        };
        let (answer, answered) = oneshot::channel();
        self.view.borrow_mut().still(
            Frame {
                x: 0.,
                y: f32::from(place.origin.y) / self.zoom,
                width: f32::from(place.size.width) / self.zoom,
                height: f32::from(place.size.height) / self.zoom,
            },
            answer,
        );
        self.cover.taking = Some(cx.spawn_in(window, async move |this, cx| {
            let still = answered.await.ok().and_then(Result::ok).and_then(image);
            let _ = this.update_in(cx, |this, window, cx| {
                this.cover.taking = None;
                if let Some(still) = still {
                    let moving = this.cover.moving.is_some();
                    this.cover
                        .replace(Some((place, still, Instant::now())), window);
                    this.cover.shown = moving;
                    cx.notify();
                }
            });
        }));
    }
}

/// The part of a frame at `bounds` to take a picture of, from its top left,
/// when `shows` of it is in view.
fn part(bounds: Bounds<Pixels>, shows: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    let top = (shows.top() - bounds.top() - px(MARGIN)).max(px(0.));
    let bottom = (shows.bottom() - bounds.top() + px(MARGIN)).min(bounds.size.height);
    (bottom > top && bounds.size.width > px(0.) && shows.size.height > px(0.))
        .then(|| Bounds::new(point(px(0.), top), size(bounds.size.width, bottom - top)))
}

pub(super) fn image(still: Still) -> Option<Arc<RenderImage>> {
    let image = image::RgbaImage::from_raw(still.width, still.height, still.pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(image)])))
}

#[cfg(test)]
mod tests {
    use super::{MARGIN, part};
    use gpui_kit::{Bounds, point, px, size};

    #[test]
    fn a_picture_holds_what_is_in_view_and_some_past_it() {
        let frame =
            |y: f32, height: f32| Bounds::new(point(px(10.), px(y)), size(px(700.), px(height)));
        let taken = |bounds, shows| {
            part(bounds, shows).map(|part| (f32::from(part.top()), f32::from(part.bottom())))
        };
        assert_eq!(
            taken(frame(100., 400.), frame(100., 300.)),
            Some((0., 400.))
        );
        assert_eq!(
            taken(frame(-5_000., 20_000.), frame(60., 800.)),
            Some((5_060. - MARGIN, 5_860. + MARGIN))
        );
        // Out of view there is nothing to cover.
        assert_eq!(taken(frame(2_000., 400.), frame(2_000., 0.)), None);
    }
}
