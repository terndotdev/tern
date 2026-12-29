//! The round corners of the card over the conversation. A device can have
//! others on one side than on the other, as one that folds has.

use gpui_kit::*;
#[cfg(target_os = "macos")]
use tern_devices::{device_video::colors_at, mini_player::rounded_bands};

/// Gives `element` corners of `radii`, clockwise from the top left.
pub(crate) fn round<E: Styled>(element: E, radii: [f32; 4]) -> E {
    let [top_left, top_right, bottom_right, bottom_left] = radii.map(px);
    element
        .rounded_tl(top_left)
        .rounded_tr(top_right)
        .rounded_br(bottom_right)
        .rounded_bl(bottom_left)
}

/// `picture` over the whole of its parent, with corners of `radii`. GPUI draws
/// a video surface as a rectangle, so this draws it in bands that end where the
/// corners do: the card's shadow and the conversation show past them. A band
/// ends on a whole pixel, so a disc in the picture's own color lies under each
/// corner and draws the pixels that the corner only touches.
#[cfg(target_os = "macos")]
pub(crate) fn rounded_video(
    picture: objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>,
    radii: [f32; 4],
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let scale = window.scale_factor();
            // Where the surface lands on the display's pixels, as GPUI rounds.
            let device = |at: Pixels| (f32::from(at) * scale).round();
            let (left, top) = (device(bounds.left()), device(bounds.top()));
            let width = device(bounds.right()) - left;
            let height = device(bounds.bottom()) - top;
            // GPUI grows a mask to whole pixels. Drawn in a little, it ends on
            // the band's own.
            let from = |origin: f32, at: u32| px((origin + at as f32 + 0.25) / scale);
            let to = |origin: f32, at: u32| px((origin + at as f32 - 0.25) / scale);
            smooth_corners(&picture, bounds, radii, window);
            let radii = radii.map(|radius| radius * scale);
            // What the bands leave out lies under the card's border.
            let border = scale;
            for band in rounded_bands(width as u32, height as u32, radii, border) {
                let mask = ContentMask {
                    bounds: Bounds::from_corners(
                        point(from(left, band.left), from(top, band.top)),
                        point(to(left, band.right), to(top, band.bottom)),
                    ),
                };
                window.with_content_mask(Some(mask), |window| {
                    window.paint_surface(bounds, picture.clone());
                });
            }
        },
    )
    .size_full()
}

/// Draws the disc under each round corner of `picture`, in the color the picture
/// has there.
#[cfg(target_os = "macos")]
fn smooth_corners(
    picture: &objc2_core_video::CVPixelBuffer,
    bounds: Bounds<Pixels>,
    radii: [f32; 4],
    window: &mut Window,
) {
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    if width <= 0. || height <= 0. {
        return;
    }
    let radii = radii.map(|radius| radius.clamp(0., width.min(height) / 2.));
    // The middle of a corner's curve, from the corner.
    let middle = |radius: f32| radius * (1. - std::f32::consts::FRAC_1_SQRT_2);
    let near = |radius: f32, whole: f32| middle(radius) / whole;
    let far = |radius: f32, whole: f32| 1. - middle(radius) / whole;
    let [top_left, top_right, bottom_right, bottom_left] = radii;
    let points = [
        (near(top_left, width), near(top_left, height)),
        (far(top_right, width), near(top_right, height)),
        (far(bottom_right, width), far(bottom_right, height)),
        (near(bottom_left, width), far(bottom_left, height)),
    ];
    let Some(colors) = colors_at(picture, points) else {
        return;
    };
    for (corner, ([r, g, b], radius)) in colors.into_iter().zip(radii).enumerate() {
        let disc = size(px(2. * radius), px(2. * radius));
        // Clockwise from the top left, against the sides that meet there.
        let left = if matches!(corner, 0 | 3) {
            bounds.left()
        } else {
            bounds.right() - disc.width
        };
        let top = if corner < 2 {
            bounds.top()
        } else {
            bounds.bottom() - disc.height
        };
        let color = Rgba { r, g, b, a: 1. };
        let disc = Bounds::new(point(left, top), disc);
        window.paint_quad(fill(disc, color).corner_radii(px(radius)));
    }
}
