//! Attaching images and files in the composer, as upstream's
//! `ComposerAttachmentStrip.tsx` and `useComposerAttachmentIntake.ts` do:
//! the + button, Cmd-V of an image or of copied files, and dropping files on
//! the conversation. What comes in shows as a thumbnail in the card and, among
//! words, as a chip in the text; `tern_composer_view::attachments` draws the
//! thumbnails, and `tern_composer_view::chips` the chips. A sent message's
//! images are fetched here and drawn by `tern_conversation_view::sent_images`.

use std::ops::Range;

use gpui_kit::component::input::InlineToken;
use tern_composer::attachments::AttachError;
use tern_composer::composer_attachments::{
    self, ComposerAttachments, Finished, Staged, State, chip_links,
};
use tern_composer_view::attachments as attachments_view;
pub(super) use tern_composer_view::intake::Preview;
use tern_composer_view::intake::{self, Source, file_sources, prepare, preview};
use tern_composer_view::text::t;
pub(super) use tern_conversation_view::images::{SentImage, SentImageRef, SentImages};
use tern_conversation_view::sent_images::ratio;
use tern_protocol::attachments::Attachment;

use super::*;

pub(super) type Attachments = ComposerAttachments<Preview>;

impl ThreadView {
    /// Whether there is a thread or a new thread to attach to.
    pub(super) fn can_attach(&self) -> bool {
        self.open.is_some() || self.draft.is_some()
    }

    /// Takes `sources` in: each shows at once as preparing, with its chip
    /// at the caret when it gets one, and is read off the UI thread.
    pub(super) fn attach(
        &mut self,
        sources: Vec<Source>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if sources.is_empty() || !self.can_attach() {
            return;
        }
        // A question that takes only its options, or that no longer takes an
        // answer, takes no files, as upstream's.
        if let Some(active) = self.active_question()
            && (active.question.allow_custom_answer == Some(false)
                || !active.can_respond
                || self.responding.contains(&active.request))
        {
            self.attach_error = Some(t(cx).question_takes_no_files.into());
            cx.notify();
            return;
        }
        let text = self.composer.read(cx).value().to_string();
        let mut chips = Vec::new();
        let mut jobs = Vec::new();
        for source in sources {
            let name = source.name();
            let chipped = composer_attachments::gets_chip(&name, &text);
            let staged = self.attachments.begin(&name, chipped);
            if chipped {
                chips.push(
                    InlineToken::new(staged.context_id(), staged.chip()).with_label(name.clone()),
                );
            }
            jobs.push((staged.id.clone(), name, source));
        }
        self.command_error = None;
        self.attach_error = None;
        self.insert_chips(chips, window, cx);
        cx.spawn_in(window, async move |this, cx| {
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
            let _ = this.update_in(cx, |this, window, cx| {
                for (id, result, preview) in prepared {
                    this.finish_attachment(&id, result, preview, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Asks for files and attaches them.
    pub(super) fn pick_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t(cx).attach.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.attach(paths.into_iter().map(Source::Path).collect(), window, cx)
            });
        })
        .detach();
    }

    /// Attaches the files dropped on the conversation or the composer.
    pub(super) fn drop_files(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attach(file_sources(paths), window, cx);
    }

    /// Puts a mention of the file at `path`, from the thread's folder, at the
    /// end of the composer, as upstream's "Add to chat" in its file tree
    /// does, and puts the caret after it.
    pub fn add_file_mention(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let link = tern_composer::composer_menu::file_link(path);
        let token = InlineToken::new(path.to_owned(), link)
            .with_label(tern_composer::composer_menu::file_label(path));
        self.composer.update(cx, |composer, cx| {
            let end = composer.value().len();
            composer.set_selected_range(end..end, cx);
        });
        self.insert_chips(vec![token], window, cx);
        self.focus_composer(window, cx);
    }

    /// Puts `chips` at the caret, each spaced from the words around it.
    fn insert_chips(
        &mut self,
        chips: Vec<InlineToken>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if chips.is_empty() {
            return;
        }
        self.composer.update(cx, |composer, cx| {
            for chip in chips {
                let text = composer.value().to_string();
                let range = composer.selected_range();
                if !text[..range.start].is_empty()
                    && !text[..range.start].ends_with(char::is_whitespace)
                {
                    composer.replace(" ", window, cx);
                }
                let at = composer.selected_range();
                let text = composer.value().to_string();
                let spaced = text[at.end..].starts_with(' ');
                let end = at.start + chip.text().len();
                if composer
                    .replace_range_with_token(at, chip, window, cx)
                    .is_err()
                {
                    continue;
                }
                if spaced {
                    composer.set_selected_range(end + 1..end + 1, cx);
                } else {
                    composer.set_selected_range(end..end, cx);
                    composer.insert(" ", window, cx);
                }
            }
        });
    }

    /// Takes the chips of `context_id` out of the text, with a space beside
    /// each.
    fn remove_chip(&mut self, context_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| {
            let text = composer.value().to_string();
            let ranges: Vec<Range<usize>> = chip_links(&text)
                .into_iter()
                .filter(|chip| chip.context_id == context_id)
                .map(|chip| chip.range)
                .collect();
            for mut range in ranges.into_iter().rev() {
                if text[range.end..].starts_with(' ') {
                    range.end += 1;
                } else if text[..range.start].ends_with(' ') {
                    range.start -= 1;
                }
                composer.set_selected_range(range, cx);
                composer.replace("", window, cx);
            }
        });
    }

    /// Ends taking in the file `id`. One that was turned away or was a
    /// repeat leaves the text.
    fn finish_attachment(
        &mut self,
        id: &str,
        result: Result<Attachment, AttachError>,
        preview: Option<Preview>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Its draft, or the answer to another question, may have been put
        // away meanwhile.
        if let Some(staged) = self
            .drafts
            .attachments_mut()
            .chain(self.question_attachments.values_mut().flatten())
            .find(|staged| staged.id == id)
        {
            staged.complete(result, preview);
            return;
        }
        let context_id = self
            .attachments
            .items()
            .iter()
            .find(|staged| staged.id == id)
            .map(Staged::context_id);
        let finished = self.attachments.finish(id, result, preview);
        // The reason shows above the card too, as upstream reports it, for
        // the tile's mark tells it only on hover.
        if finished == Finished::Failed
            && let Some(State::Failed(error)) = self
                .attachments
                .items()
                .iter()
                .find(|staged| staged.id == id)
                .map(|staged| &staged.state)
        {
            self.attach_error = Some((t(cx).attach_error)(error).into());
        }
        if let (Finished::Failed | Finished::Duplicate, Some(context_id)) = (finished, context_id) {
            self.remove_chip(&context_id, window, cx);
        }
    }

    /// Asks for the images of the rows and the queue that are not fetched
    /// yet, and reads the images steps opened.
    pub(super) fn load_sent_images(&mut self, cx: &mut Context<Self>) {
        let mut wanted = Vec::new();
        {
            let mut images = self.sent_images.borrow_mut();
            let rows = self.rows.iter().flat_map(|row| match row {
                Row::Message { images: refs, .. } => {
                    refs.iter().map(|image| image.id.to_string()).collect()
                }
                _ => Vec::new(),
            });
            // Queued messages show their images too, before they are sent.
            let queued = self
                .thread
                .queued_messages()
                .into_iter()
                .flat_map(|message| message.attachments)
                .filter(|sent| sent.image)
                .map(|sent| sent.id.to_owned());
            for id in rows.chain(queued) {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    images.entry(SharedString::from(id.clone()))
                {
                    entry.insert(SentImage::Loading);
                    wanted.push(id);
                }
            }
        }
        for id in wanted {
            cx.emit(ThreadViewEvent::LoadAttachment(id));
        }
        // The images steps opened are read for their thumbnails, once each.
        let folder = self.folder.clone();
        for row in self.rows.iter() {
            if let Row::Work(group) = row {
                for path in group.images.iter() {
                    if let Some(path) = steps::image_path(path, folder.as_deref()) {
                        images::preload(&images::ViewerItem::file(path), cx);
                    }
                }
            }
        }
    }

    /// Takes the bytes of a sent image or a page, or why they did not load.
    pub fn attachment_bytes(
        &mut self,
        id: String,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = self.page_bytes(&id, result, cx) else {
            return;
        };
        let image = result
            .ok()
            .and_then(|bytes| Some(SentImage::Ready(preview(&bytes)?, ratio(&bytes))))
            .unwrap_or(SentImage::Failed);
        self.sent_images.borrow_mut().insert(id.into(), image);
        cx.notify();
    }
}

/// What a paste in the composer asks of the thread view.
impl intake::Host for ThreadView {
    fn attach(&mut self, sources: Vec<Source>, window: &mut Window, cx: &mut Context<Self>) {
        ThreadView::attach(self, sources, window, cx)
    }
}

/// What the attachment strip asks of the thread view.
impl attachments_view::Host for ThreadView {
    type Gallery = images::Items;

    fn gallery(shown: &[&Staged<Preview>]) -> images::Items {
        shown
            .iter()
            .filter_map(|staged| {
                Some(images::ViewerItem {
                    name: staged.name.clone().into(),
                    source: images::Source::Image(staged.preview.clone()?),
                    location: None,
                })
            })
            .collect()
    }

    fn viewable(
        tile: Stateful<Div>,
        gallery: &images::Items,
        index: usize,
        view: &WeakEntity<Self>,
    ) -> Stateful<Div> {
        images::viewable(tile, gallery, index, view)
    }

    /// Removes `id`, as its × does, with its chip.
    fn remove_attachment(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(context_id) = self.attachments.remove(id).map(Staged::context_id) {
            self.remove_chip(&context_id, window, cx);
        }
        if !self
            .attachments
            .items()
            .iter()
            .any(|staged| matches!(staged.state, State::Failed(_)))
        {
            self.attach_error = None;
        }
        cx.notify();
    }
}
