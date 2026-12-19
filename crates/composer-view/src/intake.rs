//! What the composer takes in to attach, as upstream's
//! `useComposerAttachmentIntake.ts` does: files picked, pasted or dropped,
//! and image data from the clipboard, read and encoded off the UI thread
//! with a preview of an image, and what a paste attaches.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::*;
use tern_composer::attachments::{self, AttachError};
use tern_protocol::attachments::Attachment;

/// An image as GPUI draws it.
pub type Preview = Arc<Image>;

/// The view the composer is in, which attaches what comes in.
pub trait Host: Sized + 'static {
    /// Takes `sources` in, as attachments of the composer.
    fn attach(&mut self, sources: Vec<Source>, window: &mut Window, cx: &mut Context<Self>);
}

/// Something to attach, before it is read.
pub enum Source {
    Path(PathBuf),
    /// Image data from the clipboard.
    Image(Image),
}

impl Source {
    pub fn name(&self) -> String {
        match self {
            Source::Path(path) => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into()),
            Source::Image(image) => match image.format {
                // TIFF and BMP, as a screenshot or a browser may copy, go as PNG.
                ImageFormat::Tiff | ImageFormat::Bmp => "image.png".into(),
                format => format!("image.{}", format.extension()),
            },
        }
    }

    /// Its bytes, as they go.
    fn read(self, name: &str) -> Result<Vec<u8>, AttachError> {
        let unreadable = || AttachError::Unreadable(name.to_owned());
        match self {
            Source::Path(path) => std::fs::read(path).map_err(|_| unreadable()),
            Source::Image(image) => match image.format {
                ImageFormat::Tiff | ImageFormat::Bmp => {
                    let decoded =
                        image::load_from_memory(&image.bytes).map_err(|_| unreadable())?;
                    let mut png = Vec::new();
                    decoded
                        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                        .map_err(|_| unreadable())?;
                    Ok(png)
                }
                _ => Ok(image.bytes),
            },
        }
    }
}

/// What comes in from the clipboard: copied files, or image data. Text
/// pastes as text.
pub fn clipboard_sources(item: &ClipboardItem) -> Vec<Source> {
    let mut sources = Vec::new();
    for entry in item.entries() {
        match entry {
            ClipboardEntry::ExternalPaths(paths) => sources.extend(file_sources(paths)),
            ClipboardEntry::Image(image) => sources.push(Source::Image(image.clone())),
            _ => {}
        }
    }
    sources
}

/// What Cmd-V in the composer does with `item`: copied files and image
/// data are attached to `view`, after the paste, and anything else pastes as
/// text.
pub fn paste_handler<V: Host>(
    view: WeakEntity<V>,
) -> impl Fn(&ClipboardItem, &mut Window, &mut App) -> bool + 'static {
    move |item, window, cx| {
        let sources = clipboard_sources(item);
        if sources.is_empty() {
            return false;
        }
        let view = view.clone();
        // The composer is busy with the paste, and attaching edits it.
        window.defer(cx, move |window, cx| {
            let _ = view.update(cx, |this, cx| this.attach(sources, window, cx));
        });
        true
    }
}

/// The files among `paths`, as Finder copies or drags them. A folder is not
/// attached.
pub fn file_sources(paths: &ExternalPaths) -> Vec<Source> {
    paths
        .paths()
        .iter()
        .filter(|path| path.is_file())
        .cloned()
        .map(Source::Path)
        .collect()
}

/// Reads and encodes a file named `name`, with a preview when it is an
/// image. Slow for large images, so it runs off the UI thread.
pub fn prepare(name: &str, source: Source) -> (Result<Attachment, AttachError>, Option<Preview>) {
    let bytes = match source.read(name) {
        Ok(bytes) => bytes,
        Err(error) => return (Err(error), None),
    };
    let preview = preview(&bytes);
    (attachments::attach(name, bytes), preview)
}

/// `bytes` as an image GPUI draws, when they hold one a provider takes.
pub fn preview(bytes: &[u8]) -> Option<Preview> {
    let format = ImageFormat::from_mime_type(attachments::sniff_image(bytes)?)?;
    Some(Arc::new(Image::from_bytes(format, bytes.to_vec())))
}
