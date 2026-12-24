//! The messages the user sent that the server has not echoed back yet, so
//! that a message shows the moment it is sent.
//!
//! Ported in behavior from `optimisticUserMessages.ts`,
//! `deriveCommittedServerUserMessageIds` in `ChatView.logic.ts` and the
//! queued rows of `QueuedRunsControl.tsx` in `upstream/apps/web/src/components`:
//! a message shows in the conversation, or in the queue when it waits for the
//! run under way, until the server's copy takes its place. One that fails
//! leaves, and gives back what it held so the composer can take it again.

use tern_protocol::command::ContextRecord;
use tern_protocol::ids::{MessageId, ThreadId, TurnItemId};
use tern_protocol::thread::{MessageRole, ThreadProjection, TurnItemContent};

use crate::thread::{Author, Message, SentAttachment, Thread};
use crate::user_message::SteerMark;

/// How a sent message goes, which says where it shows until the server's
/// copy does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// It starts a run now, or joins the run under way.
    Turn,
    /// It steers the run under way, and shows its mark.
    Steer,
    /// It waits for the run under way to end, in the queue above the composer.
    Queue,
}

/// An attachment a sent message carries, by the id its preview is kept
/// under until the server stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalAttachment {
    pub id: String,
    pub name: String,
    pub image: bool,
}

/// A message on its way to the server. `R` is what the composer needs to
/// take it back if sending fails.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent<R> {
    pub thread: ThreadId,
    pub message: MessageId,
    /// The id its row goes by until the server's copy replaces it.
    row: TurnItemId,
    pub text: String,
    pub attachments: Vec<LocalAttachment>,
    /// The records its chips name, by the local ids of what it carries.
    pub context: Vec<ContextRecord>,
    pub intent: Intent,
    /// ISO 8601: when it was sent, which the working time counts from.
    pub sent_at: String,
    pub restore: R,
}

impl<R> Sent<R> {
    pub fn new(
        thread: ThreadId,
        message: MessageId,
        text: String,
        attachments: Vec<LocalAttachment>,
        intent: Intent,
        sent_at: String,
        restore: R,
    ) -> Self {
        Self {
            row: TurnItemId(format!("local:{}", message.0)),
            thread,
            message,
            text,
            attachments,
            context: Vec::new(),
            intent,
            sent_at,
            restore,
        }
    }

    /// With the records its chips name.
    pub fn with_context(mut self, context: Vec<ContextRecord>) -> Self {
        self.context = context;
        self
    }

    /// The message as the conversation shows it until the server's copy
    /// does.
    pub fn as_message(&self) -> Message<'_> {
        Message {
            id: &self.row,
            author: Author::User,
            text: &self.text,
            attribution: None,
            sender: None,
            steer: (self.intent == Intent::Steer).then_some(SteerMark {
                promoted: false,
                unread: true,
            }),
            streaming: false,
            attachments: self.sent_attachments(),
            context: &self.context,
            fork: None,
            unfinished: None,
            updated_at: Some(&self.sent_at),
            scheduled_task: None,
            started_at: Some(&self.sent_at),
            run: None,
        }
    }

    /// What it carries, as a sent message's attachments.
    pub fn sent_attachments(&self) -> Vec<SentAttachment<'_>> {
        self.attachments
            .iter()
            .map(|attachment| SentAttachment {
                id: &attachment.id,
                name: &attachment.name,
                image: attachment.image,
            })
            .collect()
    }
}

/// The server's copy of a local image, which can show the local preview
/// while its own bytes load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    pub local: String,
    pub stored: String,
}

/// The messages sent and not yet echoed, of every thread.
#[derive(Debug, Clone)]
pub struct Outbox<R> {
    sent: Vec<Sent<R>>,
}

impl<R> Default for Outbox<R> {
    fn default() -> Self {
        Self { sent: Vec::new() }
    }
}

impl<R> Outbox<R> {
    pub fn push(&mut self, sent: Sent<R>) {
        self.sent.push(sent);
    }

    /// The messages of `thread` the conversation shows, in the order sent.
    pub fn shown<'a>(&'a self, thread: Option<&'a ThreadId>) -> impl Iterator<Item = &'a Sent<R>> {
        self.of(thread).filter(|sent| sent.intent != Intent::Queue)
    }

    /// The messages of `thread` the queue shows, in the order sent.
    pub fn queued<'a>(&'a self, thread: Option<&'a ThreadId>) -> impl Iterator<Item = &'a Sent<R>> {
        self.of(thread).filter(|sent| sent.intent == Intent::Queue)
    }

    /// The images the messages carry, by their local ids.
    pub fn images(&self) -> impl Iterator<Item = &str> {
        (self.sent.iter())
            .flat_map(|sent| &sent.attachments)
            .filter(|attachment| attachment.image)
            .map(|attachment| attachment.id.as_str())
    }

    /// Whether a message sent to `thread` starts or joins a run the server
    /// has not shown yet, so the thread shows as working.
    pub fn busy(&self, thread: Option<&ThreadId>) -> bool {
        self.shown(thread).next().is_some()
    }

    fn of<'a>(&'a self, thread: Option<&'a ThreadId>) -> impl Iterator<Item = &'a Sent<R>> {
        self.sent
            .iter()
            .filter(move |sent| Some(&sent.thread) == thread)
    }

    /// Takes the message out after the server refused it, to give back what
    /// it held.
    pub fn fail(&mut self, message: &MessageId) -> Option<Sent<R>> {
        let index = self.sent.iter().position(|sent| &sent.message == message)?;
        Some(self.sent.remove(index))
    }

    /// Retires the messages of `thread` whose server copy shows now: in the
    /// conversation, or in the queue for one its run holds back. Returns the
    /// stored images that stand for local ones, in the order each message
    /// carried them.
    pub fn settle(&mut self, thread: &Thread) -> Vec<Handoff> {
        let Some(projection) = thread.projection.as_ref() else {
            return Vec::new();
        };
        let mut handoffs = Vec::new();
        self.sent.retain(|sent| {
            if sent.thread != projection.thread.id {
                return true;
            }
            let Some(stored) = echoed(projection, &sent.message) else {
                return true;
            };
            let local = sent.attachments.iter().filter(|local| local.image);
            let stored = stored
                .iter()
                .filter_map(SentAttachment::from_value)
                .filter(|stored| stored.image);
            handoffs.extend(local.zip(stored).map(|(local, stored)| Handoff {
                local: local.id.clone(),
                stored: stored.id.to_owned(),
            }));
            false
        });
        handoffs
    }
}

/// The attachments of `message` as the server stored them, once its copy
/// shows. Its row can trail the message by an event, so a message waits for
/// its row, unless its run holds it in the queue or has ended without it.
fn echoed<'a>(
    projection: &'a ThreadProjection,
    message: &MessageId,
) -> Option<&'a [serde_json::Value]> {
    let row = projection
        .visible_turn_items
        .iter()
        .find_map(|row| match &row.item.content {
            TurnItemContent::UserMessage {
                message_id,
                attachments,
                ..
            } if message_id == message => Some(attachments.as_slice()),
            _ => None,
        });
    if row.is_some() {
        return row;
    }
    let stored = projection
        .messages
        .iter()
        .find(|stored| &stored.id == message && stored.role == MessageRole::User)?;
    let run = stored
        .run_id
        .as_ref()
        .and_then(|id| projection.runs.iter().find(|run| &run.id == id));
    let waits_for_row = run.is_some_and(|run| {
        run.status.is_live() && run.status != tern_protocol::thread::RunStatus::Queued
    });
    (!waits_for_row).then_some(stored.attachments.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::thread::{RunStatus, ThreadStreamItem};

    /// The recorded thread: an empty snapshot, then a message and its turn.
    fn items() -> Vec<ThreadStreamItem> {
        include_str!("../../protocol/tests/fixtures/thread-stream.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .map(|value| serde_json::from_value(value).unwrap())
            .collect()
    }

    fn empty_thread() -> Thread {
        let mut thread = Thread::default();
        thread.apply(items().into_iter().next().unwrap());
        thread
    }

    fn answered_thread() -> Thread {
        let mut thread = Thread::default();
        for item in items() {
            thread.apply(item);
        }
        thread
    }

    fn thread_id(thread: &Thread) -> ThreadId {
        thread.projection.as_ref().unwrap().thread.id.clone()
    }

    /// The id of the message the recording sends.
    fn recorded_message(thread: &Thread) -> MessageId {
        thread
            .projection
            .as_ref()
            .unwrap()
            .turn_items
            .iter()
            .find_map(|item| match &item.content {
                TurnItemContent::UserMessage { message_id, .. } => Some(message_id.clone()),
                _ => None,
            })
            .unwrap()
    }

    fn sent(thread: ThreadId, message: MessageId, intent: Intent) -> Sent<&'static str> {
        Sent::new(
            thread,
            message,
            "Hello".into(),
            vec![LocalAttachment {
                id: "local-image".into(),
                name: "shot.png".into(),
                image: true,
            }],
            intent,
            "2026-12-02T00:00:00Z".into(),
            "typed text",
        )
    }

    #[test]
    fn a_sent_message_shows_until_the_server_echoes_it() {
        let answered = answered_thread();
        let thread = thread_id(&answered);
        let message = recorded_message(&answered);
        let mut outbox = Outbox::default();
        outbox.push(sent(thread.clone(), message, Intent::Turn));

        // Before the server has it, it shows, and the thread works.
        assert!(outbox.settle(&empty_thread()).is_empty());
        assert_eq!(outbox.shown(Some(&thread)).count(), 1);
        assert!(outbox.busy(Some(&thread)));
        let shown = outbox.shown(Some(&thread)).next().unwrap().as_message();
        assert_eq!(shown.text, "Hello");
        assert_eq!(shown.attachments[0].id, "local-image");

        // The server's row takes its place.
        outbox.settle(&answered);
        assert_eq!(outbox.shown(Some(&thread)).count(), 0);
        assert!(!outbox.busy(Some(&thread)));
    }

    #[test]
    fn another_threads_message_stays() {
        let answered = answered_thread();
        let other = ThreadId("other".into());
        let mut outbox = Outbox::default();
        outbox.push(sent(
            other.clone(),
            recorded_message(&answered),
            Intent::Turn,
        ));
        outbox.settle(&answered);
        assert_eq!(outbox.shown(Some(&other)).count(), 1);
        assert!(!outbox.busy(Some(&thread_id(&answered))));
    }

    #[test]
    fn a_queued_message_shows_in_the_queue_and_does_not_work() {
        let thread = ThreadId("thread".into());
        let mut outbox = Outbox::default();
        outbox.push(sent(thread.clone(), MessageId("m".into()), Intent::Queue));
        assert_eq!(outbox.shown(Some(&thread)).count(), 0);
        assert_eq!(outbox.queued(Some(&thread)).count(), 1);
        assert!(!outbox.busy(Some(&thread)));
    }

    /// The recorded thread with its message stored but no row for it yet,
    /// and its run at `status`.
    fn stored_without_row(status: RunStatus) -> Thread {
        let mut thread = answered_thread();
        let projection = thread.projection.as_mut().unwrap();
        projection
            .visible_turn_items
            .retain(|row| !matches!(row.item.content, TurnItemContent::UserMessage { .. }));
        projection.runs[0].status = status;
        thread
    }

    #[test]
    fn a_stored_message_waits_for_its_row_while_its_run_starts() {
        let thread = stored_without_row(RunStatus::Running);
        let id = thread_id(&thread);
        let mut outbox = Outbox::default();
        outbox.push(sent(id.clone(), recorded_message(&thread), Intent::Turn));
        outbox.settle(&thread);
        assert_eq!(outbox.shown(Some(&id)).count(), 1);
    }

    #[test]
    fn a_message_whose_run_waits_leaves_for_the_queue() {
        // The server holds a steer's run back: the queue shows it, not the
        // conversation.
        let thread = stored_without_row(RunStatus::Queued);
        let id = thread_id(&thread);
        let mut outbox = Outbox::default();
        outbox.push(sent(id.clone(), recorded_message(&thread), Intent::Steer));
        outbox.settle(&thread);
        assert_eq!(outbox.shown(Some(&id)).count(), 0);
    }

    #[test]
    fn a_failed_message_leaves_and_gives_back_what_it_held() {
        let thread = ThreadId("thread".into());
        let mut outbox = Outbox::default();
        outbox.push(sent(thread.clone(), MessageId("m".into()), Intent::Turn));
        let failed = outbox.fail(&MessageId("m".into())).unwrap();
        assert_eq!(failed.restore, "typed text");
        assert!(!outbox.busy(Some(&thread)));
        assert!(outbox.fail(&MessageId("m".into())).is_none());
    }

    #[test]
    fn the_stored_images_take_the_local_previews_in_order() {
        let mut outbox: Outbox<()> = Outbox::default();
        let thread = ThreadId("thread".into());
        let message = MessageId("m".into());
        outbox.push(Sent::new(
            thread.clone(),
            message.clone(),
            String::new(),
            vec![
                LocalAttachment {
                    id: "a".into(),
                    name: "a.png".into(),
                    image: true,
                },
                LocalAttachment {
                    id: "notes".into(),
                    name: "notes.md".into(),
                    image: false,
                },
                LocalAttachment {
                    id: "b".into(),
                    name: "b.png".into(),
                    image: true,
                },
            ],
            Intent::Turn,
            String::new(),
            (),
        ));
        let mut echoed = answered_thread();
        let projection = echoed.projection.as_mut().unwrap();
        projection.thread.id = thread;
        let row = projection
            .visible_turn_items
            .iter_mut()
            .find(|row| matches!(row.item.content, TurnItemContent::UserMessage { .. }))
            .unwrap();
        let TurnItemContent::UserMessage {
            message_id,
            attachments,
            ..
        } = &mut row.item.content
        else {
            unreachable!();
        };
        *message_id = message;
        *attachments = vec![
            serde_json::json!({"type": "image", "id": "stored-a", "name": "a.png"}),
            serde_json::json!({"type": "file", "id": "stored-notes", "name": "notes.md"}),
            serde_json::json!({"type": "image", "id": "stored-b", "name": "b.png"}),
        ];
        assert_eq!(
            outbox.settle(&echoed),
            [
                Handoff {
                    local: "a".into(),
                    stored: "stored-a".into()
                },
                Handoff {
                    local: "b".into(),
                    stored: "stored-b".into()
                },
            ]
        );
    }
}
