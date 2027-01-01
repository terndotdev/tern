//! What the composer takes in to attach, as upstream's
//! `useComposerAttachmentIntake.ts` does: files picked with the + button,
//! pasted or dropped, and image data from the clipboard. Each shows at once,
//! as a thumbnail or a row in the card and, among words, as a chip in the
//! text, and is read and encoded off the UI thread with a preview of an
//! image.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::input::InlineToken;
use gpui_kit::*;
use tern_composer::attachments::{self, AttachError};
use tern_composer::composer_attachments::{self, ComposerAttachments, Finished, Staged, State};
pub use tern_composer::shown::Intake;
use tern_protocol::attachments::Attachment;

use crate::chips;
use crate::composer::{Ask, Composer};
use crate::text::t;

#[cfg(test)]
mod tests;

/// An image as GPUI draws it.
pub type Preview = Arc<Image>;

/// Something to attach, before it is read.
enum Source {
    Path(PathBuf),
    /// Image data from the clipboard.
    Image(Image),
}

impl Source {
    fn name(&self) -> String {
        match self {
            Source::Path(path) => file_name(path),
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
/// data are attached to it, after the paste, and anything else pastes as
/// text.
pub(crate) fn paste_handler(
    composer: WeakEntity<Composer>,
) -> impl Fn(&ClipboardItem, &mut Window, &mut App) -> bool + 'static {
    move |item, window, cx| {
        let sources = clipboard_sources(item);
        if sources.is_empty() {
            return false;
        }
        let composer = composer.clone();
        // The composer is busy with the paste, and attaching edits it.
        window.defer(cx, move |window, cx| {
            let _ = composer.update(cx, |composer, cx| composer.attach(sources, window, cx));
        });
        true
    }
}

impl Composer {
    /// Takes `sources` in: each shows at once as preparing, with its chip at the
    /// caret when it gets one, and is read off the UI thread.
    fn attach(&mut self, sources: Vec<Source>, window: &mut Window, cx: &mut Context<Self>) {
        if sources.is_empty() {
            return;
        }
        match self.intake() {
            Intake::Open => {}
            Intake::Nowhere => return,
            Intake::Editing => return self.turn_away(t(cx).edit_takes_no_files, cx),
            Intake::Question => return self.turn_away(t(cx).question_takes_no_files, cx),
        }
        let field = self.held.field.clone();
        let text = field.read(cx).value();
        let mut chips = Vec::new();
        let mut jobs = Vec::new();
        for source in sources {
            let name = source.name();
            let chipped = composer_attachments::gets_chip(&name, &text);
            let staged = self.held.attachments.begin(&name, chipped);
            if chipped {
                chips.push(
                    InlineToken::new(staged.context_id(), staged.chip()).with_label(name.clone()),
                );
            }
            jobs.push((staged.id.clone(), source));
        }
        // What failed before goes as new files come in.
        self.ask(Ask::Attach, cx);
        self.attach_error = None;
        chips::insert(&field, chips, window, cx);
        self.read(jobs, window, cx);
        cx.notify();
    }

    /// Attaches the files at `paths`, which the user picked for it.
    pub fn attach_picked(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sources = paths.into_iter().map(Source::Path).collect();
        self.attach(sources, window, cx);
    }

    /// Reads the files at these paths, which the draft of another place began by these ids.
    /// It hands each on ([`Ask::FileRead`]), or keeps it where it holds that draft by then.
    pub fn read_picked(
        &self,
        files: impl IntoIterator<Item = (String, PathBuf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let files = files.into_iter();
        let files = files.map(|(id, path)| (id, Source::Path(path)));
        self.read(files.collect(), window, cx);
    }

    /// Reads and encodes these off the UI thread, each by its id.
    fn read(&self, jobs: Vec<(String, Source)>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |composer, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    jobs.into_iter()
                        .map(|(id, source)| {
                            let (result, preview) = prepare(&source.name(), source);
                            (id, result, preview)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            // The composer outlives the read, unless the window closed.
            let _ = composer.update_in(cx, |composer, window, cx| {
                for (id, result, preview) in prepared {
                    composer.finish_file(id, result, preview, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Says above the card why nothing is attached now.
    fn turn_away(&mut self, why: &'static str, cx: &mut Context<Self>) {
        self.attach_error = Some(why.into());
        cx.notify();
    }

    /// Has the user asked for files to attach: the + button. They are asked for none while a
    /// queued message is edited.
    pub(crate) fn pick_files(&mut self, cx: &mut Context<Self>) {
        if self.intake() == Intake::Editing {
            return self.turn_away(t(cx).edit_takes_no_files, cx);
        }
        self.ask(Ask::Pick, cx);
    }

    /// Attaches the files dropped on the view that it is in.
    pub fn drop_files(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attach(file_sources(paths), window, cx);
    }

    /// Ends taking in the file `id`. One that was turned away or was a repeat
    /// leaves the text.
    fn finish_file(
        &mut self,
        id: String,
        result: Result<Arc<Attachment>, AttachError>,
        preview: Option<Preview>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let attachments = &mut self.held.attachments;
        // Its draft may have been put away meanwhile.
        if !attachments.holds(&id) {
            let read = Ask::FileRead {
                file: id,
                result,
                preview,
            };
            return self.ask(read, cx);
        }
        let context_id = by_id(attachments, &id).map(Staged::context_id);
        let finished = attachments.finish(&id, result, preview);
        // The reason shows above the card too, as upstream reports it, for the
        // tile's mark tells it only on hover.
        if finished == Finished::Failed
            && let Some(State::Failed(error)) = by_id(attachments, &id).map(|staged| &staged.state)
        {
            self.attach_error = Some((t(cx).attach_error)(error).into());
        }
        if let (Finished::Failed | Finished::Duplicate, Some(context_id)) = (finished, context_id) {
            chips::remove(&self.held.field, &context_id, window, cx);
        }
    }

    /// Removes the attachment `id`, as its × does, with its chip.
    pub(crate) fn remove_file(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let attachments = &mut self.held.attachments;
        if let Some(context_id) = attachments.remove(id).map(Staged::context_id) {
            chips::remove(&self.held.field, &context_id, window, cx);
        }
        // The error goes with the last file that was turned away.
        let mut files = self.held.attachments.items().iter();
        if !files.any(|staged| matches!(staged.state, State::Failed(_))) {
            self.attach_error = None;
        }
        cx.notify();
    }
}

/// Asks the user for files to attach, in the system's dialog. There are none where they pick
/// none.
pub fn ask_for_files(cx: &App) -> impl Future<Output = Option<Vec<PathBuf>>> + use<> {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(t(cx).attach.into()),
    });
    async move { paths.await.ok()?.ok()? }
}

/// What a picked file is named.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into())
}

fn by_id<'a>(
    attachments: &'a ComposerAttachments<Preview>,
    id: &str,
) -> Option<&'a Staged<Preview>> {
    attachments.items().iter().find(|staged| staged.id == id)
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
