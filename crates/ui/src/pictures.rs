//! The images tern draws, held no larger and no longer than they show.
//!
//! Each is decoded off the UI thread once an element that draws it is laid
//! out, with no more pixels than it is drawn with there. While an element in
//! a window's frame draws it, it stays. Once none does, its pixels leave the
//! GPU's memory at once, and the pixels themselves stay for the reader to come
//! back to, as long as those of all the images out of sight fit
//! [`OUT_OF_SIGHT`]. Past it, the one out of sight longest goes first, and is
//! decoded again should it be drawn again.
//!
//! What draws an image keeps the size it takes on its own, so a row does not
//! move when the pixels go or come: [`Picture::natural`] outlives them.

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher as _};
use std::sync::Arc;

use gpui_kit::{
    App, AppContext as _, Global, Image, ImageCacheError, ImageSource, Pixels, RenderImage, Size,
    Task, Window, size,
};

use crate::textures::{Drawn, drop_image, drop_unless_drawn};

pub mod decode;
#[cfg(test)]
mod tests;

use decode::Fit;

/// How much memory the pixels of the images out of sight may take, in bytes.
/// About thirty screenshots, as large as an answer shows them on a Retina
/// display.
const OUT_OF_SIGHT: usize = 64 << 20;
/// An image that takes no more than this, such as a person's picture or a
/// chip's, goes only once every larger one out of sight went: letting go of it
/// gives little, and it would blink as much as a large one when it is back.
const SMALL: usize = 64 << 10;
/// As many pixels as an image has, for [`draw`].
pub const ALL: (u32, u32) = (u32::MAX, u32::MAX);

/// What an image is held by: a hash of what it is and how it is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key(u64);

impl Key {
    /// `image`, drawn as `form` names.
    pub fn new(form: &'static str, image: impl Hash) -> Self {
        let mut hasher = DefaultHasher::new();
        (form, image).hash(&mut hasher);
        Self(hasher.finish())
    }

    fn drawn(self) -> Drawn {
        Drawn("picture", self.0)
    }

    /// Whether an element in a window's frame draws it.
    pub fn is_drawn(self, cx: &App) -> bool {
        self.drawn().is_drawn(cx)
    }
}

/// An image as it was decoded.
#[derive(Clone)]
pub struct Decoded {
    pub pixels: Arc<RenderImage>,
    /// How large the image itself is.
    pub natural: Size<f32>,
}

impl Decoded {
    /// `pixels`, with nothing more to them.
    pub fn new(pixels: Arc<RenderImage>) -> Self {
        let own = pixels.size(0);
        Self {
            pixels,
            natural: size(own.width.0 as f32, own.height.0 as f32),
        }
    }
}

/// What there is of an image.
#[derive(Clone, Default)]
pub struct Picture {
    /// What to draw it from, once it is decoded and until it is let go.
    pub pixels: Option<Arc<RenderImage>>,
    /// How large it is itself, once it was decoded the first time.
    pub natural: Option<Size<f32>>,
    /// Whether it cannot be decoded.
    pub failed: bool,
}

impl Picture {
    /// It, while its pixels are here.
    pub fn decoded(&self) -> Option<Decoded> {
        Some(Decoded {
            pixels: self.pixels.clone()?,
            natural: self.natural?,
        })
    }

    /// What an `img` draws: nothing while it is decoded, and an error for one
    /// that cannot be.
    pub fn source(self) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        match self.pixels {
            Some(pixels) => Some(Ok(pixels)),
            None if self.failed => Some(Err(unreadable())),
            None => None,
        }
    }
}

/// Why an image that cannot be read or decoded is not drawn.
pub fn unreadable() -> ImageCacheError {
    ImageCacheError::Asset("the image could not be read".into())
}

#[derive(Default)]
struct Pictures {
    held: HashMap<Key, Held>,
    /// Counts the images that went out of sight, to tell which did first.
    left: Cell<u64>,
}

impl Global for Pictures {}

#[derive(Default)]
struct Held {
    picture: Picture,
    /// The most pixels asked for so far. It stays once they came, or did not,
    /// so that no frame asks for the same again.
    asked: (u32, u32),
    /// Goes up when the image is another one from now on, which pixels still
    /// being decoded are not of.
    version: u64,
    /// When it went out of sight, by [`Pictures::left`].
    left: Cell<u64>,
}

impl Held {
    fn bytes(&self) -> usize {
        let Some(pixels) = &self.picture.pixels else {
            return 0;
        };
        (0..pixels.frame_count())
            .map(|frame| pixels.as_bytes(frame).map_or(0, <[u8]>::len))
            .sum()
    }
}

/// The image held by `key`, for the element being drawn, which holds it from
/// now until it leaves its window's frame. Call it each time the element is
/// drawn. When `asked` is more pixels each way than were asked for before,
/// `decode` starts decoding that many, and the windows draw again once they
/// are there; until then the image shows as it was, if it did.
pub fn draw(
    key: Key,
    asked: (u32, u32),
    window: &mut Window,
    cx: &mut App,
    decode: impl FnOnce(&mut App) -> Task<Option<Decoded>>,
) -> Picture {
    key.drawn()
        .here(window, cx, move |cx| out_of_sight(key, cx));
    // Read first: a write counts as a change for every view that read it.
    let held = cx
        .try_global::<Pictures>()
        .and_then(|all| all.held.get(&key));
    if let Some(held) = held
        && asked.0 <= held.asked.0
        && asked.1 <= held.asked.1
    {
        return held.picture.clone();
    }
    let held = cx.default_global::<Pictures>().held.entry(key).or_default();
    let asked = (asked.0.max(held.asked.0), asked.1.max(held.asked.1));
    held.asked = asked;
    let (picture, version) = (held.picture.clone(), held.version);
    let decoding = decode(cx);
    cx.spawn(async move |cx| {
        let decoded = decoding.await;
        cx.update(|cx| take(key, version, asked, decoded, cx));
    })
    .detach();
    picture
}

/// The image held by `key` as it is, with nothing asked for it.
pub fn get(key: Key, cx: &App) -> Picture {
    (cx.try_global::<Pictures>())
        .and_then(|all| all.held.get(&key))
        .map(|held| held.picture.clone())
        .unwrap_or_default()
}

/// The most pixels asked for of the image held by `key` that it still has, or
/// is about to.
pub fn asked(key: Key, cx: &App) -> Option<(u32, u32)> {
    let held = cx.try_global::<Pictures>()?.held.get(&key)?;
    (held.asked != (0, 0)).then_some(held.asked)
}

/// What draws the image held by `key` as it is, for as long as it is held.
pub fn drawn_as_held(key: Key) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        key.drawn()
            .here(window, cx, move |cx| out_of_sight(key, cx));
        get(key, cx).source()
    }))
}

/// Puts `decoded` in place of the image held by `key`, which is another one
/// from now on, as a file written again is: it shows in the next frame, and
/// what was there until then. With nothing decoded, it is decoded anew once it
/// is drawn.
pub fn replace(key: Key, decoded: Option<Decoded>, cx: &mut App) {
    let Some(held) = cx.default_global::<Pictures>().held.get_mut(&key) else {
        return;
    };
    held.version += 1;
    if decoded.is_none() {
        held.asked = (0, 0);
    }
    let before = std::mem::replace(
        &mut held.picture,
        Picture {
            natural: decoded.as_ref().map(|decoded| decoded.natural),
            pixels: decoded.map(|decoded| decoded.pixels),
            failed: false,
        },
    );
    if let Some(pixels) = before.pixels {
        drop_image(pixels, cx);
    }
    make_room(cx);
}

/// Takes what was decoded of the image held by `key`, at `asked`, or that it
/// cannot be, unless it became another one since `version`.
fn take(key: Key, version: u64, asked: (u32, u32), decoded: Option<Decoded>, cx: &mut App) {
    let Some(held) = cx.default_global::<Pictures>().held.get_mut(&key) else {
        return;
    };
    if held.version != version {
        return;
    }
    let width = |pixels: &RenderImage| pixels.size(0).width;
    let before = match (decoded, &held.picture.pixels) {
        // Fewer were asked for before these, and came later.
        (Some(decoded), Some(drawn)) if width(&decoded.pixels) <= width(drawn) => return,
        (Some(decoded), _) => {
            // They may have been let go and asked for again meanwhile.
            held.asked = (held.asked.0.max(asked.0), held.asked.1.max(asked.1));
            held.picture.natural = Some(decoded.natural);
            held.picture.pixels.replace(decoded.pixels)
        }
        // What was decoded before still shows the image.
        (None, Some(_)) => return,
        (None, None) => {
            held.picture.failed = true;
            None
        }
    };
    if let Some(pixels) = before {
        drop_image(pixels, cx);
    }
    make_room(cx);
    cx.refresh_windows();
}

/// Hears that no window draws the image held by `key` any more.
fn out_of_sight(key: Key, cx: &mut App) {
    let Some(all) = cx.try_global::<Pictures>() else {
        return;
    };
    let Some(held) = all.held.get(&key) else {
        return;
    };
    all.left.set(all.left.get() + 1);
    held.left.set(all.left.get());
    if held.bytes() > SMALL
        && let Some(pixels) = held.picture.pixels.clone()
    {
        drop_unless_drawn(key.drawn(), pixels, cx);
    }
    make_room(cx);
}

/// Lets go of the images out of sight past [`OUT_OF_SIGHT`].
fn make_room(cx: &mut App) {
    let going = (cx.try_global::<Pictures>())
        .map(|all| all.past(OUT_OF_SIGHT, |key| key.is_drawn(cx)))
        .unwrap_or_default();
    for key in going {
        let held = cx.default_global::<Pictures>().held.get_mut(&key);
        let pixels = held.and_then(|held| {
            held.asked = (0, 0);
            held.picture.pixels.take()
        });
        if let Some(pixels) = pixels {
            drop_image(pixels, cx);
        }
    }
}

impl Pictures {
    /// The images to let go of so that those not `drawn` take no more than
    /// `most` bytes.
    fn past(&self, most: usize, drawn: impl Fn(Key) -> bool) -> Vec<Key> {
        let mut away: Vec<_> = (self.held.iter())
            .map(|(key, held)| (*key, held.bytes(), held.left.get()))
            .filter(|(key, bytes, _)| *bytes > 0 && !drawn(*key))
            .collect();
        let mut bytes: usize = away.iter().map(|(_, bytes, _)| bytes).sum();
        if bytes <= most {
            return Vec::new();
        }
        away.sort_by_key(|(_, bytes, left)| (*bytes <= SMALL, *left));
        let mut going = Vec::new();
        for (key, takes, _) in away {
            if bytes <= most {
                break;
            }
            bytes -= takes;
            going.push(key);
        }
        going
    }
}

/// The key `image` is held by, drawn as [`cover`] does.
pub fn cover_key(image: &Image) -> Key {
    Key::new("cover", image.id())
}

/// `image`, whose bytes are at hand, for an `img` that covers a place `place`
/// big and cuts off what is past it. Drawn at several sizes, it is held once,
/// as large as the largest needs it.
pub fn cover(image: &Arc<Image>, place: Size<Pixels>) -> ImageSource {
    let (key, image) = (cover_key(image), image.clone());
    ImageSource::Custom(Arc::new(move |window, cx| {
        let scale = window.scale_factor();
        let least = place.map(|side| (f32::from(side) * scale).ceil().max(1.));
        let asked = (least.width as u32, least.height as u32);
        draw(key, asked, window, cx, |cx| {
            let (image, svg) = (image.clone(), cx.svg_renderer());
            cx.background_spawn(async move {
                decode::pixels(&image, Fit::Cover(least), &svg).map(Decoded::new)
            })
        })
        .source()
    }))
}
