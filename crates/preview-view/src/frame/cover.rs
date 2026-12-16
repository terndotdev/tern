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
    /// taken.
    picture: Option<(Bounds<Pixels>, Arc<RenderImage>, Instant)>,
}

impl Cover {
    pub(super) fn picture(&self) -> Option<(Bounds<Pixels>, Arc<RenderImage>)> {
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
            return;
        }
        self.cover.moving = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update_in(cx, |this, window, cx| {
                (this.cover.moving, this.cover.taking) = (None, None);
                this.cover.replace(None, window);
                cx.notify();
            });
        }));
        let fresh = self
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

/// The part of a frame at `bounds` to take a picture of, from its top left,
/// when `shows` of it is in view.
fn part(bounds: Bounds<Pixels>, shows: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    let top = (shows.top() - bounds.top() - px(MARGIN)).max(px(0.));
    let bottom = (shows.bottom() - bounds.top() + px(MARGIN)).min(bounds.size.height);
    (bottom > top && bounds.size.width > px(0.) && shows.size.height > px(0.))
        .then(|| Bounds::new(point(px(0.), top), size(bounds.size.width, bottom - top)))
}

fn image(still: Still) -> Option<Arc<RenderImage>> {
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
