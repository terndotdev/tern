//! What the composer takes in to attach, as upstream's
//! `useComposerAttachmentIntake.ts` does: files picked with the + button,
//! pasted or dropped, and image data from the clipboard. Each shows at once,
//! as a thumbnail or a row in the card and, among words, as a chip in the
//! text, and is read and encoded off the UI thread with a preview of an
//! image. The composer's view holds what is attached and gives it through
//! [`Host`].

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::input::{InlineToken, TextareaState};
use gpui_kit::*;
use tern_composer::attachments::{self, AttachError};
use tern_composer::composer_attachments::{self, ComposerAttachments, Finished, Staged, State};
use tern_protocol::attachments::Attachment;

use crate::chips;
use crate::text::t;

#[cfg(test)]
mod tests;

/// An image as GPUI draws it.
pub type Preview = Arc<Image>;

/// Whether the composer takes files now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intake {
    Open,
    /// There is no thread or new thread to attach to.
    Nowhere,
    /// The composer holds a queued message to edit, whose text alone changes.
    Editing,
    /// The question waiting takes only its options, or takes no answer
    /// anymore, so it takes no files, as upstream's.
    Question,
}

/// The view the composer is in, which holds what is attached.
pub trait Host: Sized + 'static {
    /// The composer's text field.
    fn field(&self) -> &Entity<TextareaState>;

    /// What is attached.
    fn attachments(&mut self) -> &mut ComposerAttachments<Preview>;

    /// Whether the composer takes files now.
    fn intake(&self) -> Intake;

    /// Takes away the errors above the card, as new files come in.
    fn clear_errors(&mut self, cx: &mut Context<Self>);

    /// Shows above the card why a file was turned away, or takes that away.
    fn set_attach_error(&mut self, reason: Option<SharedString>);

    /// Ends taking in `id`, which the composer does not hold any more, wherever that is.
    fn finish_elsewhere(
        &mut self,
        id: &str,
        result: Result<Arc<Attachment>, AttachError>,
        preview: Option<Preview>,
        cx: &mut Context<Self>,
    );
}

/// Something to attach, before it is read.
enum Source {
    Path(PathBuf),
    /// Image data from the clipboard.
    Image(Image),
}

impl Source {
    fn name(&self) -> String {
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
fn clipboard_sources(item: &ClipboardItem) -> Vec<Source> {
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
pub(crate) fn paste_handler<V: Host>(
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
            let _ = view.update(cx, |view, cx| attach(view, sources, window, cx));
        });
        true
    }
}

/// Takes `sources` in: each shows at once as preparing, with its chip at the
/// caret when it gets one, and is read off the UI thread.
fn attach<V: Host>(view: &mut V, sources: Vec<Source>, window: &mut Window, cx: &mut Context<V>) {
    if sources.is_empty() {
        return;
    }
    match view.intake() {
        Intake::Open => {}
        Intake::Nowhere => return,
        Intake::Editing => return turn_away(view, t(cx).edit_takes_no_files, cx),
        Intake::Question => return turn_away(view, t(cx).question_takes_no_files, cx),
    }
    let field = view.field().clone();
    let text = field.read(cx).value();
    let mut chips = Vec::new();
    let mut jobs = Vec::new();
    for source in sources {
        let name = source.name();
        let chipped = composer_attachments::gets_chip(&name, &text);
        let staged = view.attachments().begin(&name, chipped);
        if chipped {
            chips.push(
                InlineToken::new(staged.context_id(), staged.chip()).with_label(name.clone()),
            );
        }
        jobs.push((staged.id.clone(), name, source));
    }
    view.clear_errors(cx);
    chips::insert(&field, chips, window, cx);
    cx.spawn_in(window, async move |view, cx| {
        let prepared = cx
            .background_executor()
            .spawn(async move {
                jobs.into_iter()
                    .map(|(id, name, source)| {
                        let (result, preview) = prepare(&name, source);
                        (id, result, preview)
                    })
                    .collect::<Vec<_>>()
            })
            .await;
        // The view outlives the read, unless the window closed.
        let _ = view.update_in(cx, |view, window, cx| {
            for (id, result, preview) in prepared {
                finish(view, &id, result, preview, window, cx);
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

/// Says above the card why nothing is attached now.
fn turn_away<V: Host>(view: &mut V, why: &'static str, cx: &mut Context<V>) {
    view.set_attach_error(Some(why.into()));
    cx.notify();
}

/// Asks for files and attaches them: the + button. It asks for none while a
/// queued message is edited.
pub(crate) fn pick<V: Host>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    if view.intake() == Intake::Editing {
        return turn_away(view, t(cx).edit_takes_no_files, cx);
    }
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(t(cx).attach.into()),
    });
    cx.spawn_in(window, async move |view, cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        let _ = view.update_in(cx, |view, window, cx| {
            let sources = paths.into_iter().map(Source::Path).collect();
            attach(view, sources, window, cx)
        });
    })
    .detach();
}

/// Attaches the files dropped on the view.
pub fn drop_files<V: Host>(
    view: &mut V,
    paths: &ExternalPaths,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    attach(view, file_sources(paths), window, cx);
}

/// Ends taking in the file `id`. One that was turned away or was a repeat
/// leaves the text.
fn finish<V: Host>(
    view: &mut V,
    id: &str,
    result: Result<Arc<Attachment>, AttachError>,
    preview: Option<Preview>,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let attachments = view.attachments();
    // Its draft may have been put away meanwhile.
    if !attachments.holds(id) {
        view.finish_elsewhere(id, result, preview, cx);
        return;
    }
    let context_id = by_id(attachments, id).map(Staged::context_id);
    let finished = attachments.finish(id, result, preview);
    // The reason shows above the card too, as upstream reports it, for the
    // tile's mark tells it only on hover.
    if finished == Finished::Failed
        && let Some(State::Failed(error)) = by_id(attachments, id).map(|staged| &staged.state)
    {
        let reason = (t(cx).attach_error)(error).into();
        view.set_attach_error(Some(reason));
    }
    if let (Finished::Failed | Finished::Duplicate, Some(context_id)) = (finished, context_id) {
        chips::remove(view.field(), &context_id, window, cx);
    }
}

fn by_id<'a>(
    attachments: &'a ComposerAttachments<Preview>,
    id: &str,
) -> Option<&'a Staged<Preview>> {
    attachments.items().iter().find(|staged| staged.id == id)
}

/// Removes the attachment `id`, as its × does, with its chip.
pub(crate) fn remove<V: Host>(view: &mut V, id: &str, window: &mut Window, cx: &mut Context<V>) {
    if let Some(context_id) = view.attachments().remove(id).map(Staged::context_id) {
        chips::remove(view.field(), &context_id, window, cx);
    }
    // The error goes with the last file that was turned away.
    if !view
        .attachments()
        .items()
        .iter()
        .any(|staged| matches!(staged.state, State::Failed(_)))
    {
        view.set_attach_error(None);
    }
    cx.notify();
}

/// The files among `paths`, as Finder copies or drags them. A folder is not
/// attached.
fn file_sources(paths: &ExternalPaths) -> Vec<Source> {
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
fn prepare(name: &str, source: Source) -> (Result<Arc<Attachment>, AttachError>, Option<Preview>) {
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
