//! What the server sends of the thread on screen beside its stream, and what the window knows
//! of it, on their way to the conversation.

use tern_composer_view::intake::preview;

use super::*;

#[cfg(test)]
mod tests;

impl ThreadView {
    /// Sets the thread's folder, which step labels show paths relative to
    /// and the images steps opened are found in.
    pub fn set_folder(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        let folder = folder.map(SharedString::from);
        self.conversation
            .update(cx, |conversation, cx| conversation.set_folder(folder, cx));
    }

    /// Puts a fetched page before the loaded rows, or shows why it did not load. Gives what the
    /// state has to hear of it.
    pub fn older_page(
        &mut self,
        thread: &ThreadId,
        cursor: &str,
        result: Result<ThreadHistoryPage, String>,
        cx: &mut Context<Self>,
    ) -> Option<TalkChange> {
        if self.open.as_ref() != Some(thread) {
            return None;
        }
        let _span = crate::perf::span("older page");
        self.conversation.update(cx, |conversation, cx| {
            conversation::older_page(conversation, cursor, result, cx);
            crate::perf::mark_with(|| format!("older page, {} rows", conversation.rows().len()));
        });
        self.tell_context(cx)
    }

    /// Adds a frame of a running command's output.
    pub fn command_output(
        &mut self,
        thread: &ThreadId,
        item: TurnItemId,
        frame: &CommandOutputFrame,
        cx: &mut Context<Self>,
    ) {
        if self.open.as_ref() == Some(thread) {
            self.conversation.update(cx, |conversation, cx| {
                conversation.command_output(item, frame, cx);
            });
        }
    }

    /// Keeps an item fetched whole and shows what it adds.
    pub fn fetched(&mut self, thread: &ThreadId, item: TurnItem, cx: &mut Context<Self>) {
        if self.open.as_ref() == Some(thread) {
            self.conversation
                .update(cx, |conversation, cx| conversation.fetched(item, cx));
        }
    }

    /// Whether the server's copy of the open thread has `sought`.
    pub fn has(&self, sought: &Sought, cx: &App) -> bool {
        let Some(projection) = &self.conversation.read(cx).thread.projection else {
            return false;
        };
        let mut messages = projection.messages.iter();
        messages.any(|message| match sought {
            Sought::Message(id) => message.id == *id,
            Sought::Edit { run, text, .. } => {
                message.run_id.as_ref() == Some(run) && message.text == *text
            }
        })
    }

    /// Has the Retry on a restart's notice offer itself again, where `message`
    /// is what it sent. Tells whether it is.
    pub fn retry_refused(&mut self, message: &MessageId, cx: &mut Context<Self>) -> bool {
        self.conversation.update(cx, |conversation, cx| {
            conversation.retry_refused(message, cx)
        })
    }

    /// Takes the bytes of a sent image or a page, or why they did not load.
    pub fn attachment_bytes(
        &mut self,
        id: String,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) {
        let taken = (self.pages).update(cx, |pages, cx| pages.take_bytes(&id, result, cx));
        let Some(result) = taken else {
            return;
        };
        let image = result.ok().and_then(|bytes| preview(&bytes));
        self.conversation.update(cx, |conversation, cx| {
            conversation.image_came(&id, image, cx)
        });
    }
}
