//! GPUI's Linux backends publish only text, but read images from other
//! clipboard owners. Let the same PNG serve tern and other applications.

use std::sync::{Arc, Mutex};

use arboard::{Clipboard, ImageData};
use gpui_kit::{App, AppContext as _, ClipboardEntry, ClipboardItem, Global, SvgRenderer, Window};

use crate::pictures::decode::{self, Fit};

#[derive(Default)]
struct Images {
    // On X11 dropping the last handle stops serving paste requests.
    owner: Arc<Mutex<Option<Clipboard>>>,
    // Only the most recent request may publish or show a notification.
    pending: Option<Arc<()>>,
}

impl Global for Images {}

pub(super) fn cancel_pending(cx: &mut App) {
    if cx.has_global::<Images>() {
        cx.global_mut::<Images>().pending = None;
    }
}

pub(super) fn copy(item: ClipboardItem, window: &Window, cx: &mut App) {
    let images = cx.default_global::<Images>();
    let owner = images.owner.clone();
    let current = Arc::downgrade(images.pending.insert(Arc::new(())));
    let request = current.clone();
    let svg = cx.svg_renderer();
    let write = cx.background_spawn(async move {
        write_image(&item, &svg, |data| {
            let mut owner = owner.lock().ok()?;
            if owner.is_none() {
                *owner = Some(Clipboard::new().ok()?);
            }
            // Decoding and connecting can both outlast a later copy.
            request.upgrade()?;
            owner.as_mut()?.set_image(data).ok()
        })
    });
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let success = write.await.is_some();
        if current.upgrade().is_some() {
            let _ = window.update(cx, |_, window, cx| super::feedback(success, window, cx));
        }
    })
    .detach();
}

fn write_image(
    item: &ClipboardItem,
    svg: &SvgRenderer,
    publish: impl FnOnce(ImageData<'static>) -> Option<()>,
) -> Option<()> {
    let [ClipboardEntry::Image(image)] = item.entries() else {
        return None;
    };
    let frame = decode::pixels(image, Fit::Whole, svg)?;
    let size = frame.size(0);
    let mut bytes = frame.as_bytes(0)?.to_vec();
    // GPUI draws BGRA. arboard takes straight RGBA.
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    publish(ImageData {
        width: size.width.0 as usize,
        height: size.height.0 as usize,
        bytes: bytes.into(),
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::Arc;

    use gpui_kit::{ClipboardItem, Image, ImageFormat, SvgRenderer};
    use image::RgbaImage;

    use super::write_image;

    #[test]
    fn a_copy_keeps_straight_rgba_and_reports_the_writers_result() {
        let bytes = vec![10, 21, 32, 0, 71, 28, 55, 127, 4, 59, 62, 255];
        let mut png = Cursor::new(Vec::new());
        RgbaImage::from_raw(3, 1, bytes.clone())
            .unwrap()
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let item = ClipboardItem::from(Image::from_bytes(ImageFormat::Png, png.into_inner()));
        let svg = SvgRenderer::new(Arc::new(()));
        for result in [Some(()), None] {
            let mut called = false;
            let copied = write_image(&item, &svg, |data| {
                called = true;
                assert_eq!((data.width, data.height), (3, 1));
                assert_eq!(data.bytes.as_ref(), bytes);
                result
            });
            assert!(called);
            assert_eq!(copied, result);
        }
    }

    #[test]
    fn a_broken_image_does_not_replace_the_clipboard() {
        let item = ClipboardItem::from(Image::from_bytes(ImageFormat::Png, vec![1, 2]));
        let svg = SvgRenderer::new(Arc::new(()));
        let mut called = false;
        assert!(
            write_image(&item, &svg, |_| {
                called = true;
                Some(())
            })
            .is_none()
        );
        assert!(!called);
    }
}
