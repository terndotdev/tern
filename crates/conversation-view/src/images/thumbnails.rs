//! The images the conversation shows small, read once each for every row
//! that draws them. An image's size comes first, from its header alone, so a
//! row has its height before its pictures. Its pixels are decoded once a row
//! that shows it is laid out, no more of them than it is drawn with there.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::BufReader;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, AppContext as _, Global, Image, RenderImage, Task, Window};
use tern_conversation::image_viewer::Extent;
use tern_ui::textures::drop_image;

use super::decode::{self, Head};
use super::{SentImages, Source, ViewerItem, cache_key};

#[cfg(test)]
mod tests;

/// By where each image is.
#[derive(Default)]
struct Thumbnails(HashMap<String, Thumbnail>);

impl Global for Thumbnails {}

/// How far reading an image has come.
#[derive(Clone)]
pub(super) enum Thumbnail {
    Measuring,
    Ready(Small),
    Failed,
}

/// An image whose size is known.
#[derive(Clone)]
pub(super) struct Small {
    pub natural: Extent,
    pub vector: bool,
    /// What it is drawn from, once decoded.
    pub pixels: Option<Arc<RenderImage>>,
    /// The bytes of a web image, which is fetched once. A file is read again
    /// each time its pixels are wanted.
    bytes: Option<Arc<Image>>,
    /// The most pixels asked for so far. It is kept once they came, or did
    /// not, so that no frame asks for the same again.
    asked: (u32, u32),
}

/// How far reading `item` has come, if it was started.
pub(super) fn get(item: &ViewerItem, cx: &App) -> Option<Thumbnail> {
    let key = cache_key(&item.source)?;
    cx.try_global::<Thumbnails>()?.0.get(&key).cloned()
}

/// The bytes of `item`, if it is a web image fetched before.
pub(super) fn bytes(item: &ViewerItem, cx: &App) -> Option<Arc<Image>> {
    match get(item, cx) {
        Some(Thumbnail::Ready(small)) => small.bytes,
        _ => None,
    }
}

/// How far reading `item` has come, starting with its size the first time.
/// The window draws again once that is known. `None` for an image that is
/// neither a file nor on the web.
pub(super) fn measure(item: &ViewerItem, cx: &mut App) -> Option<Thumbnail> {
    let key = cache_key(&item.source)?;
    match cx.default_global::<Thumbnails>().0.entry(key.clone()) {
        Entry::Occupied(entry) => return Some(entry.get().clone()),
        Entry::Vacant(entry) => entry.insert(Thumbnail::Measuring),
    };
    let measured: Task<Option<(Head, Option<Arc<Image>>)>> = match &item.source {
        Source::File(path) => {
            let path = path.clone();
            cx.background_spawn(async move {
                let file = super::open_file(&path)?;
                Some((decode::head(BufReader::new(file))?, None))
            })
        }
        _ => {
            let read = read(item, cx);
            cx.background_spawn(async move {
                let image = read.await?;
                let head = decode::head(std::io::Cursor::new(&image.bytes))?;
                Some((head, Some(image)))
            })
        }
    };
    cx.spawn(async move |cx| {
        let thumbnail = match measured.await {
            Some((head, bytes)) => Thumbnail::Ready(Small {
                natural: head.natural,
                vector: head.vector,
                pixels: None,
                bytes,
                asked: (0, 0),
            }),
            None => Thumbnail::Failed,
        };
        cx.update(|cx| {
            cx.default_global::<Thumbnails>().0.insert(key, thumbnail);
            cx.refresh_windows();
        });
    })
    .detach();
    Some(Thumbnail::Measuring)
}

/// What to draw `item` from in a place `place` big in `window`, for a row
/// being laid out: the pixels decoded so far, while more are decoded if the
/// place shows more. `None` until the first are there.
pub(super) fn pixels(
    item: &ViewerItem,
    place: Extent,
    window: &Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let key = cache_key(&item.source)?;
    let Some(Thumbnail::Ready(small)) = cx.default_global::<Thumbnails>().0.get_mut(&key) else {
        return None;
    };
    let scale = window.scale_factor();
    let place = Extent::new(place.width * scale, place.height * scale);
    // A vector has as many pixels as the place.
    let natural = if small.vector { place } else { small.natural };
    let (width, height) = decode::fitted(natural, place);
    let pixels = small.pixels.clone();
    if width > small.asked.0 || height > small.asked.1 {
        small.asked = (width, height);
        decode(key, item, Extent::new(width as f32, height as f32), cx);
    }
    pixels
}

/// Decodes `item`, kept by `key`, with no more pixels than fit `most`. The
/// window draws again once it is.
fn decode(key: String, item: &ViewerItem, most: Extent, cx: &mut App) {
    let (read, svg) = (read(item, cx), cx.svg_renderer());
    let decoded =
        cx.background_spawn(async move { decode::pixels(&*read.await?, Some(most), &svg) });
    cx.spawn(async move |cx| {
        let decoded = decoded.await;
        cx.update(|cx| {
            if take(&key, decoded, cx) {
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

/// Takes the pixels decoded for the image kept by `key`, or that there are
/// none. Whether that changes what is drawn.
fn take(key: &str, decoded: Option<Arc<RenderImage>>, cx: &mut App) -> bool {
    let thumbnails = &mut cx.default_global::<Thumbnails>().0;
    let Some(thumbnail) = thumbnails.get_mut(key) else {
        return false;
    };
    let Thumbnail::Ready(small) = thumbnail else {
        return false;
    };
    let width = |pixels: &RenderImage| pixels.size(0).width;
    match (decoded, &small.pixels) {
        // Fewer were asked for before these, and came later.
        (Some(pixels), Some(drawn)) if width(&pixels) <= width(drawn) => false,
        (Some(pixels), _) => {
            if let Some(before) = small.pixels.replace(pixels) {
                drop_image(before, cx);
            }
            true
        }
        // What was decoded before still shows the image.
        (None, Some(_)) => false,
        (None, None) => {
            *thumbnail = Thumbnail::Failed;
            true
        }
    }
}

/// Reads the bytes of `item`, a file or a web image.
fn read(item: &ViewerItem, cx: &App) -> Task<Option<Arc<Image>>> {
    let none: SentImages = Rc::default();
    super::read(item, &none, cx).unwrap_or(Task::ready(None))
}
