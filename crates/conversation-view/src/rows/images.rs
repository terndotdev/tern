//! The images the rows show, to have at hand before they are drawn: those
//! the messages carry come from the server, and those the steps opened from
//! this computer's disk.

use std::collections::hash_map::Entry;

use gpui_kit::*;
use tern_conversation::QueuedMessage;

use super::Row;
use crate::images::{self, SentImage, SentImages, ViewerItem};
use crate::steps;

/// The images `rows` and the `queued` messages carry that `cache` does not
/// have, by attachment id, for the view to fetch. They show as loading from
/// now on, so each is asked for once.
pub fn unfetched(rows: &[Row], queued: &[QueuedMessage<'_>], cache: &SentImages) -> Vec<String> {
    let in_rows = rows.iter().flat_map(|row| match row {
        Row::Message { images, .. } => images.iter().map(|image| image.id.to_string()).collect(),
        _ => Vec::new(),
    });
    // Queued messages show their images too, before they are sent.
    let in_queue = queued
        .iter()
        .flat_map(|message| &message.attachments)
        .filter(|sent| sent.image)
        .map(|sent| sent.id.to_owned());
    let mut cache = cache.borrow_mut();
    let mut wanted = Vec::new();
    for id in in_rows.chain(in_queue) {
        if let Entry::Vacant(entry) = cache.entry(SharedString::from(id.clone())) {
            entry.insert(SentImage::Loading);
            wanted.push(id);
        }
    }
    wanted
}

/// Starts reading how large the images are that the steps of `rows` opened,
/// for their thumbnails, once each. None is decoded until its row is laid
/// out. `folder` is the thread's, which relative paths are under. A step may
/// have written an image that shows again, so those are looked at too.
pub fn preload_opened(rows: &[Row], folder: Option<&str>, cx: &mut App) {
    for row in rows {
        if let Row::Work(group) = row {
            for path in group.images.iter() {
                if let Some(path) = steps::image_path(path, folder) {
                    images::preload(&ViewerItem::file(path), cx);
                }
            }
        }
    }
    images::look_again(cx);
}
