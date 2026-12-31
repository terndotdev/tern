//! What an image's bytes hold: its size, read from its header alone, and
//! its pixels, no more of them than the place it is drawn in shows.

use std::io::{BufRead, Cursor, Read as _, Seek};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{DevicePixels, Image, ImageFormat, RenderImage, Size, SvgRenderer, SvgSize, size};
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::{self, FilterType};
use image::metadata::Orientation;
use image::{
    AnimationDecoder as _, Delay, DynamicImage, Frame, ImageDecoder as _, ImageReader, ImageResult,
    Rgba, RgbaImage,
};

use super::Decoded;

#[cfg(test)]
mod tests;

/// How much of an image's start says what it is.
const START: u64 = 512;
/// The least and the most pixels a vector drawn whole gets along its longer
/// side: enough that a small icon is sharp across a window, and no more than
/// a window's memory takes.
const VECTOR: (f32, f32) = (2_560., 8_192.);
/// How much memory the frames of an animation may take. A minute of a
/// screen recording would take gigabytes, twice over with the window's.
const ANIMATION: usize = 256 << 20;

/// What an image is, as its header says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Head {
    pub format: ImageFormat,
    /// Its size as it is drawn, turned as a photo says it was taken. A vector's
    /// is not in its header: [`decoded`] reads it with the pixels.
    pub natural: Size<f32>,
    /// Whether it is a vector, which draws sharp at any size.
    pub vector: bool,
}

impl Head {
    /// A vector's size is not known until all of it is read, so this stands
    /// for it. It fills the room there is for it, whatever its size.
    pub const VECTOR: Self = Self {
        format: ImageFormat::Svg,
        natural: Size {
            width: 1.,
            height: 1.,
        },
        vector: true,
    };
}

/// Reads the header of `image`, and none of its pixels.
pub fn head(mut image: impl BufRead + Seek) -> Option<Head> {
    let mut start = Vec::new();
    image.by_ref().take(START).read_to_end(&mut start).ok()?;
    image.rewind().ok()?;
    let Ok(format) = image::guess_format(&start) else {
        return is_svg(&start).then_some(Head::VECTOR);
    };
    let drawn = gpui_format(format)?;
    let mut decoder = ImageReader::with_format(image, format)
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    let (width, height) = match decoder.orientation().ok()? {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (height, width),
        Orientation::NoTransforms
        | Orientation::Rotate180
        | Orientation::FlipHorizontal
        | Orientation::FlipVertical => (width, height),
    };
    Some(Head {
        format: drawn,
        natural: size(width as f32, height as f32),
        vector: false,
    })
}

fn gpui_format(format: image::ImageFormat) -> Option<ImageFormat> {
    Some(match format {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::WebP => ImageFormat::Webp,
        image::ImageFormat::Bmp => ImageFormat::Bmp,
        image::ImageFormat::Tiff => ImageFormat::Tiff,
        _ => return None,
    })
}

fn is_svg(start: &[u8]) -> bool {
    String::from_utf8_lossy(start)
        .to_ascii_lowercase()
        .contains("<svg")
}

/// How many of its pixels an image is decoded with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fit {
    /// All of them.
    Whole,
    /// As many as fit inside this many each way.
    Inside(Size<f32>),
    /// As many as cover this many each way, for a place that cuts off the
    /// longer side.
    Cover(Size<f32>),
}

impl Fit {
    /// How much smaller or larger an image `natural` big gets, or `None` for
    /// all it has.
    fn scale(self, natural: Size<f32>) -> Option<f32> {
        let ratios = |most: Size<f32>| (most.width / natural.width, most.height / natural.height);
        match self {
            Fit::Whole => None,
            Fit::Inside(most) => Some(ratios(most)).map(|(across, down)| across.min(down)),
            Fit::Cover(least) => Some(ratios(least)).map(|(across, down)| across.max(down)),
        }
    }
}

/// The pixels an image `natural` big is decoded at to fit `most`: never more
/// than it has, and at least one each way.
pub fn fitted(natural: Size<f32>, most: Size<f32>) -> (u32, u32) {
    reduced(natural, Fit::Inside(most))
}

fn reduced(natural: Size<f32>, fit: Fit) -> (u32, u32) {
    scaled(
        natural,
        fit.scale(natural).map_or(1., |scale| scale.min(1.)),
    )
}

fn scaled(size: Size<f32>, scale: f32) -> (u32, u32) {
    let side = |length: f32| ((length * scale).round() as u32).max(1);
    (side(size.width), side(size.height))
}

/// The pixels of `image`, as many as `fit` says, as [`decoded`] reads them.
pub fn pixels(image: &Image, fit: Fit, svg: &SvgRenderer) -> Option<Arc<RenderImage>> {
    decoded(image, fit, svg).map(|decoded| decoded.pixels)
}

/// `image` with all its pixels, as a PNG file.
pub fn png(image: &Image, svg: &SvgRenderer) -> Option<Image> {
    let whole = pixels(image, Fit::Whole, svg)?;
    let own = whole.size(0);
    let mut bytes = whole.as_bytes(0)?.to_vec();
    // GPUI draws them blue first.
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let picture = RgbaImage::from_raw(own.width.0 as u32, own.height.0 as u32, bytes)?;
    let mut png = Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Image::from_bytes(ImageFormat::Png, png.into_inner()))
}

/// `image` with as many pixels as `fit` says, and how large it is itself. Of
/// an animation, only the first frame: only a Markdown preview plays one
/// ([`whole`]), and its frames together take many times the memory.
pub fn decoded(image: &Image, fit: Fit, svg: &SvgRenderer) -> Option<Decoded> {
    if image.format == ImageFormat::Svg {
        return vector(&image.bytes, fit, svg);
    }
    let mut decoder = ImageReader::new(Cursor::new(&image.bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);
    let see_through = picture.color().has_alpha();
    let natural = size(picture.width() as f32, picture.height() as f32);
    let picture = shrunk(picture.into_rgba8(), fit, see_through);
    Some(Decoded {
        pixels: render_image(vec![Frame::new(picture)]),
        natural,
    })
}

/// `picture` with no more pixels than `fit` takes. Smoothed as it shrinks, so
/// small text in a screenshot stays readable.
fn shrunk(mut picture: RgbaImage, fit: Fit, see_through: bool) -> RgbaImage {
    let natural = size(picture.width() as f32, picture.height() as f32);
    let (width, height) = reduced(natural, fit);
    if (width, height) == picture.dimensions() {
        return picture;
    }
    if !see_through {
        return imageops::resize(&picture, width, height, FilterType::CatmullRom);
    }
    // A pixel nobody sees has a color too, often black, which would bleed
    // into the edge beside it. Each color weighs as much as it is seen.
    for Rgba([red, green, blue, alpha]) in picture.pixels_mut() {
        for color in [red, green, blue] {
            *color = (u16::from(*color) * u16::from(*alpha)).div_ceil(255) as u8;
        }
    }
    let mut small = imageops::resize(&picture, width, height, FilterType::CatmullRom);
    for Rgba([red, green, blue, alpha]) in small.pixels_mut() {
        for color in [red, green, blue] {
            let seen = u16::from(*color) * 255 / u16::from((*alpha).max(1));
            *color = seen.min(255) as u8;
        }
    }
    small
}

/// The vector `bytes` hold, drawn as large as `fit` says, or sharp enough
/// for a window.
fn vector(bytes: &[u8], fit: Fit, svg: &SvgRenderer) -> Option<Decoded> {
    // GPUI's parsed SVG keeps its size to itself, so it is read here.
    let own = usvg::Tree::from_data(bytes, &usvg::Options::default())
        .ok()?
        .size();
    let natural = size(own.width(), own.height());
    let scale = fit.scale(natural).unwrap_or_else(|| {
        // Twice its own size, as GPUI draws one, unless that is too few.
        let longer = natural.width.max(natural.height);
        (longer * 2.).clamp(VECTOR.0, VECTOR.1) / longer
    });
    let (width, height) = scaled(natural, scale);
    let pixels = size(DevicePixels(width as i32), DevicePixels(height as i32));
    let parsed = svg.parse_svg(bytes).ok()?;
    let pixels = svg
        .render_parsed(&parsed, SvgSize::ExactSize(pixels))
        .ok()?;
    Some(Decoded { pixels, natural })
}

/// `image` as a Markdown preview draws it: whole, since the text view lays
/// it out by its pixels, and an animation with the frames it plays, as many
/// as fit [`ANIMATION`].
pub fn whole(image: &Image, svg: &SvgRenderer) -> Option<Arc<RenderImage>> {
    let bytes = Cursor::new(&image.bytes);
    let frames = match image.format {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(bytes).ok()?;
            decoder.set_limits(image::Limits::default()).ok()?;
            thinned(decoder.into_frames(), ANIMATION)
        }
        ImageFormat::Webp => {
            let mut decoder = WebPDecoder::new(bytes).ok()?;
            if !decoder.has_animation() {
                return pixels(image, Fit::Whole, svg);
            }
            decoder.set_background_color(Rgba([0, 0, 0, 0])).ok()?;
            thinned(decoder.into_frames(), ANIMATION)
        }
        // The text view lays a vector out by the scale GPUI draws it at.
        ImageFormat::Svg => return svg.render_single_frame(&image.bytes, 1.).ok(),
        _ => return pixels(image, Fit::Whole, svg),
    };
    (!frames.is_empty()).then(|| render_image(frames))
}

/// The frames of an animation that fit `most` bytes. Of one that has more,
/// every second frame goes, as often as it takes, and the one before each
/// shows for both: it plays as long as it did, in fewer steps. A frame that
/// cannot be decoded is left out.
fn thinned(frames: impl Iterator<Item = ImageResult<Frame>>, most: usize) -> Vec<Frame> {
    let mut kept: Vec<Frame> = Vec::new();
    let mut bytes = 0;
    let mut every = 1;
    for (at, frame) in frames.filter_map(Result::ok).enumerate() {
        if at % every != 0 {
            if let Some(last) = kept.pop() {
                kept.push(longer(last, frame.delay()));
            }
            continue;
        }
        bytes += frame.buffer().len();
        kept.push(frame);
        while bytes > most && kept.len() > 1 {
            let mut halved = Vec::with_capacity(kept.len().div_ceil(2));
            let mut all = kept.into_iter();
            while let Some(frame) = all.next() {
                halved.push(match all.next() {
                    Some(gone) => longer(frame, gone.delay()),
                    None => frame,
                });
            }
            kept = halved;
            bytes = kept.iter().map(|frame| frame.buffer().len()).sum();
            every *= 2;
        }
    }
    kept
}

/// `frame`, shown for `more` too.
fn longer(frame: Frame, more: Delay) -> Frame {
    let delay = Duration::from(frame.delay()) + Duration::from(more);
    let (left, top) = (frame.left(), frame.top());
    let delay = Delay::from_saturating_duration(delay);
    Frame::from_parts(frame.into_buffer(), left, top, delay)
}

/// `frames` as GPUI draws them, blue first.
fn render_image(mut frames: Vec<Frame>) -> Arc<RenderImage> {
    for frame in &mut frames {
        for Rgba([red, _, blue, _]) in frame.buffer_mut().pixels_mut() {
            std::mem::swap(red, blue);
        }
    }
    Arc::new(RenderImage::new(frames))
}
