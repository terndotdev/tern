//! What other features use of the conversation: a message waiting for the
//! run under way, which the composer's queue shows and changes, who sent a
//! message, the attachments a message carries, the run that a message meets,
//! which question one answers, and the context links in a message's text,
//! which the composer recalls as their labels.

pub mod context_references;

use tern_protocol::ids::{RunId, RuntimeRequestId, ScheduledTaskId, ThreadId};

/// A question by its request and its place there.
pub type QuestionKey = (RuntimeRequestId, usize);

/// A run under way, as a message meets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnderWay {
    /// Whether the message can steer it, or has to wait for it.
    pub can_steer: bool,
}

/// Who sent a user message, when it was not the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attribution {
    /// A scheduled task sent it.
    Automation,
    /// An agent in another thread sent it.
    Agent,
    /// The server sent it on its own.
    Server,
}

/// The thread whose agent sent a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sender<'a> {
    pub thread: &'a ThreadId,
    /// Its title, as the message carries it from a linked server.
    pub title: Option<&'a str>,
    /// Whether it is on a linked server rather than this one.
    pub linked: bool,
}

/// An attachment a message carries, as the server stored it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentAttachment<'a> {
    /// The stored attachment's id, which its asset URL names.
    pub id: &'a str,
    pub name: &'a str,
    /// Whether it is an image, which shows as a thumbnail.
    pub image: bool,
}

impl<'a> SentAttachment<'a> {
    /// The attachment a message carries as `value`, such as
    /// `{"type": "image", "id": …, "name": …}`.
    pub fn from_value(value: &'a serde_json::Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?,
            name: value.get("name")?.as_str()?,
            image: value.get("type").and_then(serde_json::Value::as_str) == Some("image"),
        })
    }
}

/// What becomes of a queued message that is sent now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendsNow {
    /// It starts its own run, as none is under way.
    Starts,
    /// It joins this run, which is under way.
    Joins(RunId),
}

/// What the window has to know of a [`QueuedMessage`], to edit it or to send it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedText {
    /// The run it starts.
    pub run: RunId,
    pub text: String,
    /// Whether it carries anything, so that it can go without text.
    pub has_attachments: bool,
    /// What sending it now comes to, if it can go.
    pub now: Option<SendsNow>,
}

/// A message waiting for the run under way to end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedMessage<'a> {
    /// The run it starts, which cancelling it drops.
    pub run: &'a RunId,
    pub text: &'a str,
    /// What it carries, such as images, which show as thumbnails.
    pub attachments: Vec<SentAttachment<'a>>,
    /// The run under way it can join now instead of waiting, when the
    /// provider can take it.
    pub steer_into: Option<&'a RunId>,
    /// Whether its run can start now, as no run is under way.
    pub starts_now: bool,
    /// Who sent it, when it was not the user.
    pub attribution: Option<Attribution>,
    /// The scheduled task that sent it.
    pub scheduled_task: Option<&'a ScheduledTaskId>,
    /// The thread whose agent sent it, for a message an agent sent.
    pub sender: Option<Sender<'a>>,
}

impl QueuedMessage<'_> {
    /// Whether "Send now" can send it: it starts a run of its own, or joins
    /// the one under way.
    pub fn can_send_now(&self) -> bool {
        self.now().is_some()
    }

    /// What that comes to, if it can.
    pub fn now(&self) -> Option<SendsNow> {
        if self.starts_now {
            return Some(SendsNow::Starts);
        }
        self.steer_into.cloned().map(SendsNow::Joins)
    }
}
