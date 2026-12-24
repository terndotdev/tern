//! The images a sent message carries, above its bubble, as upstream's
//! standalone media. The thread view fetches them and keeps them in its
//! [`SentImages`]; this draws them from there, and a click opens the viewer
//! through the view's [`ImageHost`].

use std::io::Cursor;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tern_ui::look::{Lucide, Spinner};
use tern_ui::pictures::cover;

use crate::images::{self, ImageHost, SentImage, SentImageRef, SentImages};

/// How tall a message's lone image shows, and a two-image collage,
/// upstream's `h-48`.
const SENT_TALL: f32 = 192.;
/// How wide a collage of a message's images is, upstream's `w-80`.
const SENT_WIDE: f32 = 320.;
/// The corners of a message's images, upstream's `rounded-2xl`.
const SENT_RADIUS: f32 = 16.;

/// The width over the height of the image in `bytes`, or 1 when unknown.
pub fn ratio(bytes: &[u8]) -> f32 {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .filter(|(_, height)| *height > 0)
        .map(|(width, height)| width as f32 / height as f32)
        .unwrap_or(1.)
}

/// Which corners of a cell are the shape's, rounded: top left, top right,
/// bottom left and bottom right.
type Corners = [Option<Pixels>; 4];

/// `element` with `corners` rounded.
fn round<E: Styled + FluentBuilder>(element: E, corners: Corners) -> E {
    let [top_left, top_right, bottom_left, bottom_right] = corners;
    element
        .when_some(top_left, |this, radius| this.rounded_tl(radius))
        .when_some(top_right, |this, radius| this.rounded_tr(radius))
        .when_some(bottom_left, |this, radius| this.rounded_bl(radius))
        .when_some(bottom_right, |this, radius| this.rounded_br(radius))
}

/// One sent image, filling its cell, at most `most` big: the image, a spinner
/// while it loads, or a mark when it could not. GPUI clips to a rectangle, so
/// the cell and its image round the shape's corners themselves.
fn sent_cell<V: ImageHost>(
    id: SharedString,
    image: &SentImageRef,
    state: SentImage,
    most: gpui_kit::Size<Pixels>,
    corners: Corners,
    open: Option<(&images::Items, usize, &WeakEntity<V>)>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let cell = div()
        .id(id)
        .relative()
        .overflow_hidden()
        .bg(theme.background)
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.muted_foreground);
    let cell = round(cell, corners);
    match state {
        SentImage::Ready(preview, _) => {
            let tooltip = image.name.clone();
            let picture = round(
                img(cover(&preview, most))
                    .size_full()
                    .object_fit(ObjectFit::Cover),
                corners,
            );
            let cell = cell
                .child(picture)
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx));
            match open {
                Some((items, index, view)) => images::viewable(cell, items, index, view),
                None => cell,
            }
        }
        SentImage::Loading => cell.child(Spinner::new().small().color(theme.muted_foreground)),
        SentImage::Failed => cell.child(Icon::new(Lucide::ImageOff).size_4()),
    }
}

/// The images a sent message carries, above its bubble, as upstream's
/// standalone media: a lone image 192px tall in its own shape, and several
/// as a collage in one rounded shape split by hairlines. Each is as tall
/// while it loads as once it shows, so the row keeps its height. With text
/// under them, the corner by the bubble tightens as upstream's does.
pub fn sent_images<V: ImageHost>(
    row: &SharedString,
    refs: &[SentImageRef],
    cache: &SentImages,
    above_text: bool,
    view: &WeakEntity<V>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let cache = cache.borrow();
    let state = |image: &SentImageRef| cache.get(&image.id).cloned().unwrap_or(SentImage::Loading);
    // The viewer steps through the message's images, less those that did
    // not load, as upstream's.
    let viewable: Vec<usize> = (0..refs.len())
        .filter(|&index| !matches!(state(&refs[index]), SentImage::Failed))
        .collect();
    let gallery: images::Items = viewable
        .iter()
        .map(|&index| images::ViewerItem::sent(&refs[index].id, &refs[index].name))
        .collect();
    let r = Some(px(SENT_RADIUS));
    let tight = Some(px(if above_text { 6. } else { SENT_RADIUS }));
    let cell = |index: usize, most: gpui_kit::Size<Pixels>, corners: Corners| {
        let image = &refs[index];
        let open = viewable
            .iter()
            .position(|&shown| shown == index)
            .map(|at| (&gallery, at, view));
        sent_cell(
            SharedString::from(format!("sent-image-{row}-{index}")),
            image,
            state(image),
            most,
            corners,
            open,
            cx,
        )
    };
    let shape = |element: Div| {
        element
            .flex_none()
            .rounded(px(SENT_RADIUS))
            .when(above_text, |this| this.rounded_br(px(6.)))
            .border_1()
            .border_color(theme.border)
    };
    if refs.len() == 1 {
        let width = match state(&refs[0]) {
            SentImage::Ready(_, ratio) => {
                (SENT_TALL * ratio).clamp(SENT_TALL / 2., SENT_WIDE * 1.5)
            }
            _ => SENT_WIDE * 0.8,
        };
        // Its shape's border takes a point off each side.
        let most = size(px(width - 2.), px(SENT_TALL - 2.));
        return shape(div().w(px(width)).h(px(SENT_TALL)))
            .child(cell(0, most, [r, r, r, tight]).size_full())
            .into_any_element();
    }
    // The hairlines are the collage's fill showing between its cells.
    let collage = shape(v_flex().w(px(SENT_WIDE)).gap_px().bg(theme.border));
    let half = SENT_TALL / 2.;
    let most = size(px(SENT_WIDE), px(SENT_TALL));
    let collage = match refs.len() {
        2 => collage.child(
            h_flex()
                .h(px(SENT_TALL))
                .gap_px()
                .child(cell(0, most, [r, None, r, None]).flex_1().h_full())
                .child(cell(1, most, [None, r, None, tight]).flex_1().h_full()),
        ),
        3 => collage.child(
            h_flex()
                .h(px(SENT_TALL))
                .gap_px()
                .child(
                    cell(0, most, [r, None, r, None])
                        .flex_basis(px(0.))
                        .flex_grow(3.)
                        .h_full(),
                )
                .child(
                    v_flex()
                        .flex_basis(px(0.))
                        .flex_grow(2.)
                        .h_full()
                        .gap_px()
                        .child(cell(1, most, [None, r, None, None]).flex_1().w_full())
                        .child(cell(2, most, [None, None, None, tight]).flex_1().w_full()),
                ),
        ),
        count => collage.children((0..count).step_by(2).map(|first| {
            let top = first == 0;
            let bottom = first + 2 >= count;
            let pair = first + 1 < count;
            let at = |on: bool, radius: Option<Pixels>| if on { radius } else { None };
            let left = [
                at(top, r),
                at(top && !pair, r),
                at(bottom, r),
                at(bottom && !pair, tight),
            ];
            let row = h_flex()
                .h(px(half))
                .gap_px()
                .child(cell(first, most, left).flex_1().h_full());
            if pair {
                let right = [None, at(top, r), None, at(bottom, tight)];
                row.child(cell(first + 1, most, right).flex_1().h_full())
            } else {
                row
            }
        })),
    };
    collage.into_any_element()
}
