//! The images and files of the thread view. What the composer attaches is
//! taken in by `tern_composer_view::intake` and drawn by
//! `tern_composer_view::attachments`; a sent message's images are fetched
//! here and drawn by `tern_conversation_view::sent_images`.

use tern_composer::composer_attachments::{ComposerAttachments, Staged};
use tern_composer_view::attachments as attachments_view;
pub(super) use tern_composer_view::intake::Preview;
use tern_composer_view::intake::{self, Intake, preview};
pub(super) use tern_conversation_view::images::{SentImage, SentImages};
use tern_conversation_view::rows::{preload_opened, unfetched};
use tern_conversation_view::sent_images::ratio;

use super::*;

pub(super) type Attachments = ComposerAttachments<Preview>;

impl ThreadView {
    /// Whether there is a thread or a new thread to attach to.
    pub(super) fn can_attach(&self) -> bool {
        self.open.is_some() || self.draft.is_some()
    }

    /// Puts a mention of the file at `path`, from the thread's folder, at the
    /// end of the composer, and the caret after it.
    pub fn add_file_mention(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        tern_composer_view::chips::mention_file(&self.held.field, path, window, cx);
        self.focus_composer(window, cx);
    }

    /// Asks for the images of the rows and the queue that are not fetched
    /// yet, and reads the images steps opened.
    pub(super) fn load_sent_images(&mut self, cx: &mut Context<Self>) {
        let queued = self.conversation.thread.queued_messages();
        for id in unfetched(self.conversation.rows(), &queued, &self.sent_images) {
            cx.emit(ThreadViewEvent::LoadAttachment(id));
        }
        preload_opened(
            self.conversation.rows(),
            self.conversation.folder().map(|folder| folder.as_ref()),
            cx,
        );
    }

    /// Takes the bytes of a sent image or a page, or why they did not load.
    pub fn attachment_bytes(
        &mut self,
        id: String,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = self.pages.take_bytes(&id, result, cx) else {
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

/// What taking files in asks of the thread view.
impl intake::Host for ThreadView {
    fn field(&self) -> &Entity<TextareaState> {
        &self.held.field
    }

    fn attachments(&mut self) -> &mut Attachments {
        &mut self.held.attachments
    }

    fn intake(&self) -> Intake {
        if !self.can_attach() {
            return Intake::Nowhere;
        }
        match self.active_question() {
            Some(active)
                if active.question.allow_custom_answer == Some(false)
                    || !active.can_respond
                    || self.responding.contains(&active.request) =>
            {
                Intake::Question
            }
            _ => Intake::Open,
        }
    }

    fn clear_errors(&mut self) {
        self.command_error = None;
        self.attach_error = None;
    }

    fn set_attach_error(&mut self, reason: Option<SharedString>) {
        self.attach_error = reason;
    }

    /// One in the draft of another thread, or in the answer to another
    /// question.
    fn put_away(&mut self, id: &str) -> Option<&mut Staged<Preview>> {
        self.held
            .put_away()
            .chain(self.answering.attached_mut())
            .find(|staged| staged.id == id)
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
}
