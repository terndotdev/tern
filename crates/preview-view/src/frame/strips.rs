//! A page's picture, cut across into strips.
//!
//! A picture goes into the GPU's memory whole, within the frame that draws it
//! first, and one of a tall page takes longer than that frame has. So a page
//! is pictured in strips, and only those in view are drawn: a page that
//! scrolls into view, or back, puts in one of them at a time.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::*;
use tern_preview::host::Still;
use tern_ui::textures::{Kept, while_drawn};

/// The least a strip is tall, in the picture's rows, unless the picture is
/// less. It is the least side GPUI gives a texture, so none is left empty
/// below a strip.
const STRIP: u32 = 1024;
/// A pixel's blue, green, red and alpha.
const PIXEL: usize = 4;

/// What cutting a [`Still`] gives, which can be done beside the window.
pub(super) struct Cut {
    images: Vec<Arc<RenderImage>>,
    rows: Vec<Range<u32>>,
    width: u32,
}

/// The strips of a picture, from its top down.
#[derive(Clone, PartialEq)]
pub(super) struct Strips {
    kept: Kept,
    /// Which rows of the picture each strip shows. It holds the row before and
    /// the one after them too ([`held`]).
    rows: Rc<[Range<u32>]>,
    width: u32,
}

/// What becomes of a strip in the GPU's memory once it is out of view.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Unseen {
    /// It stays while there is room, for a page that scrolls back into view.
    Stays,
    /// It goes at once, for a picture that is replaced as it is shown.
    Goes,
}

impl Cut {
    /// Nothing when `still` holds no pixels, or fewer than it says.
    pub(super) fn new(still: Still) -> Option<Self> {
        let (width, height) = (still.width, still.height);
        let row = width as usize * PIXEL;
        if row == 0 || height == 0 || still.pixels.len() < row * height as usize {
            return None;
        }
        let rows = strips(height);
        let images = if rows.len() == 1 {
            vec![image(width, height, still.pixels)?]
        } else {
            rows.iter()
                .map(|rows| {
                    let held = held(rows, height);
                    let bytes = held.start as usize * row..held.end as usize * row;
                    let pixels = still.pixels.get(bytes)?.to_vec();
                    image(width, held.end - held.start, pixels)
                })
                .collect::<Option<_>>()?
        };
        Some(Self {
            images,
            rows,
            width,
        })
    }
}

fn image(width: u32, height: u32, pixels: Vec<u8>) -> Option<Arc<RenderImage>> {
    let image = image::RgbaImage::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(image)])))
}

/// The rows each strip of a picture `height` rows tall shows. They are as
/// tall as each other, but for what the last one lacks.
fn strips(height: u32) -> Vec<Range<u32>> {
    let step = height.div_ceil((height / STRIP).max(1)).max(1);
    (0..height)
        .step_by(step as usize)
        .map(|top| top..(top + step).min(height))
        .collect()
}

/// The rows a strip that shows `rows` holds. A picture drawn at another size
/// than its own blends each row with the next, those at a strip's edge too.
fn held(rows: &Range<u32>, height: u32) -> Range<u32> {
    rows.start.saturating_sub(1)..(rows.end + 1).min(height)
}

impl Strips {
    pub(super) fn new(cut: Cut, cx: &mut App) -> Self {
        Self {
            kept: Kept::new(cut.images, cx),
            rows: cut.rows.into(),
            width: cut.width,
        }
    }

    fn height(&self) -> u32 {
        self.rows.last().map_or(0, |rows| rows.end)
    }

    /// How much memory the picture takes, in bytes.
    pub(super) fn bytes(&self) -> usize {
        let images = self.kept.images().iter();
        images
            .filter_map(|image| image.as_bytes(0))
            .map(<[u8]>::len)
            .sum()
    }

    /// The picture's width and height, in pixels.
    pub(super) fn size(&self) -> (u32, u32) {
        (self.width, self.height())
    }

    /// The blue, green, red and alpha of the pixel at `x` in `row`.
    pub(super) fn pixel(&self, x: u32, row: u32) -> Option<[u8; PIXEL]> {
        let at = self.rows.iter().position(|rows| rows.contains(&row))?;
        let held = held(&self.rows[at], self.height());
        let pixels = self.kept.images().get(at)?.as_bytes(0)?;
        let pixel = (row - held.start) as usize * self.width as usize + x as usize;
        pixels.get(pixel * PIXEL..)?.first_chunk().copied()
    }

    /// Draws the strips in view of the picture over `place`.
    pub(super) fn paint(
        &self,
        place: Bounds<Pixels>,
        unseen: Unseen,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (view, scale) = (window.content_mask().bounds, window.scale_factor());
        // The strips meet on whole pixels of the display, between those the
        // whole picture would start and end on, so there is neither a gap nor
        // a row drawn twice.
        let pixel = |side: Pixels| (f32::from(window.pixel_snap(side)) * scale).round();
        let (top, bottom) = (pixel(place.top()), pixel(place.bottom()));
        let height = self.height();
        let edge = |row: u32| {
            let down = (bottom - top) * row as f32 / height as f32;
            px((top + down.round()) / scale)
        };
        for (rows, image) in self.rows.iter().zip(self.kept.images()) {
            let shown = Bounds::from_corners(
                point(place.left(), edge(rows.start)),
                point(place.right(), edge(rows.end)),
            );
            if !shown.intersects(&view) {
                continue;
            }
            match unseen {
                Unseen::Stays => self.kept.draw(image, window, cx),
                Unseen::Goes => while_drawn(image, window, cx),
            }
            let held = held(rows, height);
            let row = shown.size.height / (rows.end - rows.start) as f32;
            let whole = Bounds::from_corners(
                point(
                    shown.left(),
                    shown.top() - row * (rows.start - held.start) as f32,
                ),
                point(
                    shown.right(),
                    shown.bottom() + row * (held.end - rows.end) as f32,
                ),
            );
            // A strip that cannot be drawn leaves the page itself.
            let _ = window.paint_image(shown, whole, Corners::default(), image.clone(), 0, false);
        }
    }
}

#[cfg(test)]
impl Strips {
    /// All of `image` as one strip.
    pub(super) fn whole(image: Arc<RenderImage>, cx: &mut App) -> Self {
        let size = image.size(0).map(|side| side.0 as u32);
        let rows = std::iter::once(0..size.height).collect();
        Self::new(
            Cut {
                images: vec![image],
                rows,
                width: size.width,
            },
            cx,
        )
    }

    pub(super) fn images(&self) -> &[Arc<RenderImage>] {
        self.kept.images()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        Bounds, Context, IntoElement, Render, Styled as _, TestAppContext, Window, canvas, point,
        px, size,
    };
    use tern_preview::host::{Frame, Still};

    use super::{Cut, PIXEL, STRIP, Strips, Unseen, strips};

    /// A still two pixels wide whose every pixel holds its row and its side.
    fn still(height: u32) -> Still {
        let pixels = (0..height * 2)
            .flat_map(|at| (at / 2 * 256 + at % 2).to_be_bytes())
            .collect();
        Still {
            width: 2,
            height,
            pixels,
            part: Frame {
                x: 0.,
                y: 0.,
                width: 1.,
                height: height as f32 / 2.,
            },
        }
    }

    #[test]
    fn strips_follow_each_other_down_the_picture_and_fill_a_texture_each() {
        for height in [1, 1_023, 1_024, 2_047, 2_048, 4_097, 5_008, 8_000] {
            let strips = strips(height);
            assert_eq!(strips[0].start, 0);
            assert_eq!(strips[strips.len() - 1].end, height);
            assert!(strips.windows(2).all(|two| two[0].end == two[1].start));
            assert!(strips.iter().all(|rows| rows.len() < 2 * STRIP as usize));
            let (_, whole) = strips.split_last().unwrap();
            assert!(whole.iter().all(|rows| rows.len() >= STRIP as usize));
        }
        // A page 2,504 points tall on a display with two pixels to a point.
        assert_eq!(strips(5_008).len(), 4);
    }

    #[gpui_kit::test]
    fn a_cut_picture_holds_every_pixel_and_the_rows_beside_each_strip(cx: &mut TestAppContext) {
        let whole = still(5_000);
        let cut = Cut::new(whole.clone()).unwrap();
        let strips = cx.update(|cx| Strips::new(cut, cx));
        assert_eq!(strips.size(), (2, 5_000));
        for (at, pixel) in whole.pixels.as_chunks::<PIXEL>().0.iter().enumerate() {
            let at = at as u32;
            assert_eq!(strips.pixel(at % 2, at / 2).as_ref(), Some(pixel));
        }
        assert_eq!(strips.pixel(0, 5_000), None);
        // 1,250 rows each: the first and the last have a neighbor less.
        let rows = |image: &gpui_kit::RenderImage| image.size(0).height.0;
        let tall: Vec<_> = strips.images().iter().map(|image| rows(image)).collect();
        assert_eq!(tall, [1_251, 1_252, 1_252, 1_251]);
        assert_eq!(strips.bytes(), 2 * PIXEL * (5_000 + 6));
    }

    /// Draws a picture while it is in sight, as the cover of a page that moves.
    struct Cover {
        strips: Strips,
        unseen: Unseen,
        shown: bool,
    }

    impl Render for Cover {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (strips, unseen, shown) = (self.strips.clone(), self.unseen, self.shown);
            let place = Bounds::new(point(px(0.), px(0.)), size(px(1.), px(400.)));
            canvas(
                |_, _, _| {},
                move |_, _, window, cx| {
                    if shown {
                        strips.paint(place, unseen, window, cx);
                    }
                },
            )
            .size_full()
        }
    }

    #[gpui_kit::test]
    fn only_a_picture_that_may_come_back_stays_out_of_sight(cx: &mut TestAppContext) {
        for (unseen, stays) in [(Unseen::Stays, true), (Unseen::Goes, false)] {
            let window = cx.add_window(|_, cx| Cover {
                strips: Strips::new(Cut::new(still(4_096)).unwrap(), cx),
                unseen,
                shown: true,
            });
            let held = |cx: &mut TestAppContext| {
                let holds = |cover: &mut Cover, window: &mut Window, _: &mut Context<Cover>| {
                    let mut images = cover.strips.images().iter();
                    images.all(|image| window.has_image_atlas_entry(image))
                };
                window.update(cx, holds).unwrap()
            };
            assert!(held(cx));
            let hide = |cover: &mut Cover, _: &mut Window, cx: &mut Context<Cover>| {
                cover.shown = false;
                cx.notify();
            };
            window.update(cx, hide).unwrap();
            cx.run_until_parked();
            // What the frame let go of goes with the next update.
            cx.update(|_| {});
            assert_eq!(held(cx), stays);
        }
    }

    #[test]
    fn a_still_with_fewer_pixels_than_it_says_gives_no_picture() {
        let mut short = still(5_000);
        short.pixels.truncate(5_000);
        assert!(Cut::new(short).is_none());
        assert!(Cut::new(still(0)).is_none());
    }
}
