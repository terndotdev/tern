//! How tests use the composer of a conversation, and a conversation with no window's state
//! behind it.

use std::sync::{Arc, Mutex, MutexGuard};

use gpui_kit::component::input::TextareaState;
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::shown::Shown;
use tern_composer_view::composer::Ask;
use tern_conversation::facts::UnderWay;
use tern_conversation::outbox::{Outbox, Sent};
use tern_conversation_view::rows::RowAsk;
use tern_protocol::command::{Command, DispatchMode};
use tern_protocol::ids::RuntimeRequestId;
use tern_protocol::thread::ApprovalDecision;
use tern_ui::Sends;

use super::*;
use crate::state::{AnswerAsk, ShownTalk};

/// What a composer sent: the text, how it goes and how many files.
#[derive(Clone, Default)]
pub(super) struct Said(Arc<Mutex<Vec<OneSaid>>>);

type OneSaid = (String, DispatchMode, usize);

impl Said {
    pub(super) fn borrow(&self) -> MutexGuard<'_, Vec<OneSaid>> {
        self.0.lock().unwrap()
    }

    pub(super) fn take(&self) -> Vec<OneSaid> {
        std::mem::take(&mut self.borrow())
    }
}

/// No server with scheduled tasks.
pub(super) fn no_tasks(cx: &mut App) -> Entity<Tasks> {
    cx.new(|_| Tasks::new(|choice, _, _| choice.selection()))
}

/// What a link offers where there is no window to open it in.
pub(super) fn no_links() -> LinkItems {
    Box::new(|_, _| Vec::new())
}

/// What the user does in the composer.
impl PaneView {
    pub(crate) fn field(&self, cx: &App) -> Entity<TextareaState> {
        self.composer.read(cx).field().clone()
    }

    /// The text that the composer holds.
    pub(crate) fn typed(&self, cx: &App) -> String {
        self.composer.read(cx).text(cx)
    }

    /// What the empty composer says.
    pub(crate) fn shown_placeholder(&self, cx: &App) -> SharedString {
        let field = self.field(cx);
        field.read(cx).presentation().placeholder().clone()
    }

    /// Why the last file was turned away.
    pub(crate) fn attach_error(&self, cx: &App) -> Option<String> {
        self.composer.read(cx).attach_error().map(str::to_owned)
    }

    /// Begins, ends or takes files of the composer, as reading them does.
    pub(crate) fn with_files<R>(
        &self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ComposerAttachments<attach::Preview>) -> R,
    ) -> R {
        self.composer.update(cx, |composer, cx| {
            cx.notify();
            change(composer.attachments_mut())
        })
    }

    /// One with no window around it, over which nothing opens.
    pub(crate) fn alone(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let providers = cx.new(|_| Content::default());
        Self::new(
            Sends::unheard(),
            &providers,
            &no_tasks(cx),
            no_links(),
            window,
            cx,
        )
    }

    /// Sends the queued message that starts `run` now.
    pub(crate) fn send_queued_now(&self, run: &RunId, cx: &mut Context<Self>) {
        self.ask(TalkAsk::SendQueued(run.clone()), cx);
    }

    /// Picks `value` for the question shown, as a click on its option does.
    pub(crate) fn option_clicked(
        &self,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.question_focus.focus(window, cx);
        let question = self.question().unwrap().active.key();
        self.ask(TalkAsk::Answer(AnswerAsk::Pick { question, value }), cx);
    }

    /// Has the state do what the user asks, as the window does.
    pub(super) fn ask(&self, ask: TalkAsk, cx: &mut Context<Self>) {
        if let Some(stream) = self.talk.stream() {
            self.asks.send(PaneAsk::Talk(stream, ask), cx);
        }
    }

    /// Asks this of the window, as a click in it does.
    pub(crate) fn ask_window(&self, ask: PaneAsk, cx: &mut Context<Self>) {
        self.asks.send(ask, cx);
    }

    /// Does this in a row, as a click there does.
    pub(crate) fn ask_in_row(&self, ask: RowAsk, cx: &mut Context<Self>) {
        let context = self.conversation.read(cx).row_context();
        context.asks.send(ask, cx);
    }

    /// Answers an approval, as a click on its button does.
    pub(crate) fn respond(
        &self,
        request: RuntimeRequestId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        self.ask_in_row(
            RowAsk::Window(conversation::Ask::Respond { request, decision }),
            cx,
        );
    }

    /// Whether the answer to `request` is on its way.
    pub(crate) fn responding(&self, request: &RuntimeRequestId, cx: &App) -> bool {
        let context = self.conversation.read(cx).row_context();
        context.responding.contains(request)
    }

    /// Whether the run under way is being stopped.
    pub(crate) fn stopping(&self, cx: &App) -> bool {
        self.conversation.read(cx).row_context().stopping
    }

    /// The images of sent messages that it holds, by their ids.
    pub(crate) fn sent_image_ids(&self, cx: &App) -> Vec<String> {
        let images = self.images(cx).sent.borrow();
        let mut ids: Vec<_> = images.keys().map(SharedString::to_string).collect();
        ids.sort();
        ids
    }

    /// The images in the messages that it shows, by their ids, and whether each is there.
    pub(crate) fn images_in_rows(&self, cx: &App) -> Vec<(String, bool)> {
        let held = self.images(cx).sent.borrow();
        let images = self
            .conversation
            .read(cx)
            .rows()
            .iter()
            .flat_map(|row| match row {
                Row::Message { images, .. } => images.to_vec(),
                _ => Vec::new(),
            });
        let images = images.map(|image| {
            let is_there = matches!(held.get(&image.id), Some(images::SentImage::Ready(..)));
            (image.id.to_string(), is_there)
        });
        images.collect()
    }

    pub(crate) fn fill_draft(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |composer, cx| composer.fill(text, window, cx));
    }

    pub(crate) fn send_clicked(&self, modifiers: Modifiers, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |composer, cx| composer.send_clicked(modifiers, cx));
    }

    pub(crate) fn stop(&self, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.stop(cx));
    }

    pub(crate) fn advance_question(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |composer, cx| composer.advance_question(window, cx));
    }

    pub(crate) fn previous_question(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |composer, cx| composer.previous_question(window, cx));
    }

    pub(crate) fn drop_files(
        &self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer
            .update(cx, |composer, cx| composer.drop_files(paths, window, cx));
    }
}

/// Has `view` show these messages as on their way to its thread.
pub(super) fn show_sent(view: &mut PaneView, sent: Vec<Sent>, cx: &mut Context<PaneView>) {
    let shown = ShownTalk {
        sending: Outbox::new(sent.into_iter().map(Arc::new)),
        ..ShownTalk::nothing()
    };
    view.show_talk(shown, Vec::new(), cx);
}

/// Has the composer of `view` go by a run that is under way, as the state says.
pub(super) fn show_run(view: &mut PaneView, cx: &mut Context<PaneView>) {
    let composer = Shown {
        working: true,
        under_way: Some(UnderWay { can_steer: true }),
        ..Shown::nothing()
    };
    let shown = ShownTalk {
        composer,
        ..ShownTalk::nothing()
    };
    view.show_talk(shown, Vec::new(), cx);
}

/// Has the composer of `view` be on a thread, and takes what it sends, as the window does: it
/// is empty after each.
pub(super) fn record(view: &Entity<PaneView>, cx: &mut gpui_kit::VisualTestContext) -> Said {
    let said = Said::default();
    let sent = said.clone();
    let take = |view: &mut PaneView,
                (sent, ask): (Said, Ask),
                window: &mut Window,
                cx: &mut Context<PaneView>| {
        let Ask::Send { alternate, .. } = ask else {
            return;
        };
        view.composer.update(cx, |composer, cx| {
            let (held, mode) = (composer.draft(cx), composer.dispatch_mode(alternate, cx));
            let mut files = ComposerAttachments::from_items(held.attachments);
            let (text, files) = files.outgoing(&held.text);
            let thread = ThreadId("thread".into());
            let command =
                tern_composer::command::send_message(thread, &text, !files.is_empty(), mode);
            let Some(Command::MessageDispatch {
                text,
                dispatch_mode,
                ..
            }) = command
            else {
                return;
            };
            sent.borrow().push((text, dispatch_mode, files.len()));
            composer.compose(Some(String::new()), Some(Vec::new()), cx);
            composer.settle(window, cx);
        });
    };
    let window = cx.update(|window, _| window.window_handle());
    view.update(cx, |view, cx| {
        #[expect(clippy::disallowed_methods, reason = "a test has no state behind it")]
        let to = cx.weak_entity();
        let asks = Sends::new(to, window, move |ask| (sent.clone(), ask), take);
        view.composer
            .update(cx, |composer, cx| composer.turn(true, asks, cx));
    });
    said
}
