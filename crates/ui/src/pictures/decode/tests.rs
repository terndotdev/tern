use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{Image, ImageFormat, RenderImage, SvgRenderer, size};
use image::codecs::gif::GifEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::{Delay, ExtendedColorType, Frame, ImageEncoder as _, Rgba, RgbaImage};

use super::{Fit, decoded, fitted, head, pixels, png as as_png, thinned, whole};

fn png(picture: &RgbaImage) -> Vec<u8> {
    let mut bytes = Vec::new();
    picture
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

/// A picture no two pixels in a row of which are alike.
fn busy(width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_fn(width, height, |x, y| {
        Rgba([(x * 7) as u8, (y * 13) as u8, (x ^ y) as u8, 255])
    })
}

fn renderer() -> SvgRenderer {
    SvgRenderer::new(Arc::new(()))
}

fn drawn_size(drawn: &RenderImage) -> (i32, i32) {
    let size = drawn.size(0);
    (size.width.0, size.height.0)
}

#[test]
fn an_images_size_is_known_from_its_header_alone() {
    let bytes = png(&busy(300, 200));
    // Cut off where the pixels start.
    let read = head(Cursor::new(&bytes[..64])).unwrap();
    assert_eq!(read.natural, size(300., 200.));
    assert!(!read.vector);
    let cut = Image::from_bytes(ImageFormat::Png, bytes[..64].to_vec());
    assert!(pixels(&cut, Fit::Whole, &renderer()).is_none());

    assert!(
        head(Cursor::new(b"<?xml version='1.0'?><svg/>"))
            .unwrap()
            .vector
    );
    assert_eq!(head(Cursor::new(b"no image")), None);
}

#[test]
fn a_photo_taken_sideways_is_as_large_as_it_is_drawn() {
    // An EXIF block whose one field says to turn the photo by 90 degrees.
    let exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new(&mut bytes);
    encoder.set_exif_metadata(exif.to_vec()).unwrap();
    encoder
        .write_image(&[90; 80 * 40 * 3], 80, 40, ExtendedColorType::Rgb8)
        .unwrap();

    let natural = head(Cursor::new(&bytes)).unwrap().natural;
    assert_eq!(natural, size(40., 80.));
    let photo = Image::from_bytes(ImageFormat::Jpeg, bytes);
    let drawn = pixels(&photo, Fit::Whole, &renderer()).unwrap();
    assert_eq!(drawn_size(&drawn), (40, 80));
    let small = pixels(&photo, Fit::Inside(size(40., 40.)), &renderer()).unwrap();
    assert_eq!(drawn_size(&small), (20, 40));
}

#[test]
fn an_image_is_decoded_to_fit_its_place_and_never_larger_than_it_is() {
    let most = size(956., 596.);
    assert_eq!(fitted(size(2880., 1800.), most), (954, 596));
    assert_eq!(fitted(size(300., 200.), most), (300, 200));
    // Too long to have a whole pixel across.
    assert_eq!(fitted(size(100., 90_000.), most), (1, 596));

    let screenshot = Image::from_bytes(ImageFormat::Png, png(&busy(300, 200)));
    let within = |fit| drawn_size(&pixels(&screenshot, fit, &renderer()).unwrap());
    assert_eq!(within(Fit::Inside(size(60., 60.))), (60, 40));
    assert_eq!(within(Fit::Inside(size(900., 900.))), (300, 200));
    assert_eq!(within(Fit::Whole), (300, 200));
}

#[test]
fn what_nobody_sees_does_not_darken_the_edge_of_a_smaller_image() {
    // White up to a third of the way, then black nobody sees.
    let logo = RgbaImage::from_fn(
        90,
        30,
        |x, _| {
            if x < 31 { Rgba([255; 4]) } else { Rgba([0; 4]) }
        },
    );
    let logo = Image::from_bytes(ImageFormat::Png, png(&logo));
    let small = pixels(&logo, Fit::Inside(size(30., 30.)), &renderer()).unwrap();
    let mut faint = 0;
    for pixel in small.as_bytes(0).unwrap().as_chunks::<4>().0 {
        let [blue, green, red, alpha] = *pixel;
        faint += usize::from((1..255).contains(&alpha));
        if alpha > 8 {
            assert!(red > 250 && green > 250 && blue > 250, "{pixel:?}");
        }
    }
    assert!(faint > 0, "no edge was smoothed");
}

#[test]
fn a_vector_is_as_sharp_as_its_place() {
    let icon = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8"/>"#;
    let icon = Image::from_bytes(ImageFormat::Svg, icon.to_vec());
    let small = pixels(&icon, Fit::Inside(size(476., 476.)), &renderer()).unwrap();
    assert_eq!(drawn_size(&small), (476, 238));
    // Across the whole window.
    let large = pixels(&icon, Fit::Whole, &renderer()).unwrap();
    assert_eq!(drawn_size(&large), (2560, 1280));
}

#[test]
fn an_image_keeps_its_own_size_however_many_pixels_it_is_decoded_with() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 33 10"/>"#;
    let svg = Image::from_bytes(ImageFormat::Svg, svg.to_vec());
    let screenshot = Image::from_bytes(ImageFormat::Png, png(&busy(300, 200)));
    for (image, own) in [(svg, size(33., 10.)), (screenshot, size(300., 200.))] {
        for fit in [
            Fit::Whole,
            Fit::Inside(size(60., 60.)),
            Fit::Cover(size(7., 7.)),
        ] {
            assert_eq!(decoded(&image, fit, &renderer()).unwrap().natural, own);
        }
    }
}

#[test]
fn a_vector_goes_to_other_apps_as_a_png_in_its_colors() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="#102030"/></svg>"##;
    let svg = Image::from_bytes(ImageFormat::Svg, svg.to_vec());
    let copy = as_png(&svg, &renderer()).unwrap();
    assert_eq!(copy.format, ImageFormat::Png);
    let copy = image::load_from_memory(&copy.bytes).unwrap().into_rgba8();
    assert_eq!(copy.dimensions(), (2560, 1280));
    assert_eq!(*copy.get_pixel(1280, 640), Rgba([0x10, 0x20, 0x30, 255]));
    let broken = Image::from_bytes(ImageFormat::Svg, b"<svg".to_vec());
    assert!(as_png(&broken, &renderer()).is_none());
}

fn frames(count: u32) -> impl Iterator<Item = image::ImageResult<Frame>> {
    (0..count).map(|_| {
        let delay = Delay::from_numer_denom_ms(100, 1);
        Ok(Frame::from_parts(RgbaImage::new(10, 10), 0, 0, delay))
    })
}

/// How long each of `frames` shows, in milliseconds.
fn shown_for(frames: &[Frame]) -> Vec<u128> {
    (frames.iter())
        .map(|frame| Duration::from(frame.delay()).as_millis())
        .collect()
}

#[test]
fn an_animation_with_too_many_frames_plays_as_long_in_fewer() {
    // A frame of 10 by 10 pixels takes 400 bytes.
    assert_eq!(shown_for(&thinned(frames(5), 2_000)), [100; 5]);
    // The sixth is one too many: every second goes, then every fourth stays.
    assert_eq!(shown_for(&thinned(frames(6), 2_000)), [200; 3]);
    assert_eq!(shown_for(&thinned(frames(11), 2_000)), [400, 400, 300]);
    // One frame alone is kept, however large.
    assert_eq!(shown_for(&thinned(frames(4), 100)), [400]);
    assert!(thinned(frames(0), 100).is_empty());
}

#[test]
fn only_a_markdown_preview_holds_every_frame_of_an_animation() {
    let mut bytes = Vec::new();
    GifEncoder::new(&mut bytes)
        .try_encode_frames(frames(3))
        .unwrap();
    let animation = Image::from_bytes(ImageFormat::Gif, bytes);
    let still = pixels(&animation, Fit::Whole, &renderer()).unwrap();
    assert_eq!(still.frame_count(), 1);
    let playing = whole(&animation, &renderer()).unwrap();
    assert_eq!(playing.frame_count(), 3);
    assert_eq!(drawn_size(&playing), (10, 10));
}
