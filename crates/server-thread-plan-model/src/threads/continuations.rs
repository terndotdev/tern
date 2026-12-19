//! What a continuation a provider offers becomes, ported from `ProviderContinuationService.ts`:
//! whether the thread takes it (`fate`) and the automatic message it dispatches
//! (`offer_message`). `tern-server-threads`' `threads::continuations` reads the thread, holds the
//! offers of one thread in order and dispatches the message inside the adapter's check.

use serde_json::{Value, json};
use tern_server_projection_model::thread::Thread;

/// `CONTINUATION_MESSAGE_TEXT`.
pub const MESSAGE_TEXT: &str = "Background task completed.";

/// What becomes of an offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// The thread takes none: the adapter is told to drop the offer (`clearIfCurrent`).
    Clear,
    /// A delegated task's completion, whose wake the server dispatches itself
    /// (`threads::delegation::follow`): the offer, which only another server could have made, is
    /// dropped without telling the adapter.
    Drop,
    /// It dispatches its message.
    Dispatch,
}

/// What becomes of an offer to `thread`: an archived or deleted thread takes none, and a
/// delegated task's completion (`delegated`) is not offered through an adapter in own mode.
pub fn fate(thread: &Thread, delegated: bool) -> Fate {
    if thread.archived() || thread.deleted() {
        Fate::Clear
    } else if delegated {
        Fate::Drop
    } else {
        Fate::Dispatch
    }
}

/// A notification as upstream stores it: `OrchestrationV2NotificationSource` encodes a command
/// and a subagent in their legacy shapes, which older clients read.
pub fn stored_notification(notification: &Value) -> Value {
    let mut notification = notification.clone();
    let source = &mut notification["source"];
    match source["kind"].as_str() {
        Some("command") => *source = json!({ "kind": "background_command" }),
        Some("subagent") => {
            let mut legacy = json!({ "kind": "background_task", "work": "subagent" });
            if let Some(child) = source.get("childThreadId") {
                legacy["childThreadId"] = child.clone();
            }
            *source = legacy;
        }
        _ => {}
    }
    notification
}

/// The automatic message an offer dispatches, queued behind a run under way, from the agent.
#[derive(Debug, Clone, PartialEq)]
pub struct OfferMessage {
    /// The notice the adapter gave in place of the user's text, else `MESSAGE_TEXT`.
    pub text: String,
    /// `server` for a wake that delivers its text (`message_text`); `provider` for one whose
    /// output the adapter buffered, the default, since Claude would drain an empty buffer instead
    /// of prompting the text.
    pub creation_source: &'static str,
    /// The offer's notification as stored, else a background task's update.
    pub notification: Value,
}

/// The message an offer with `detail`, `delivery` and its stored `notification` dispatches.
pub fn offer_message(
    detail: Option<&str>,
    delivery: Option<&str>,
    notification: Option<&Value>,
) -> OfferMessage {
    OfferMessage {
        text: detail.unwrap_or(MESSAGE_TEXT).to_owned(),
        creation_source: if delivery == Some("message_text") {
            "server"
        } else {
            "provider"
        },
        notification: notification.cloned().unwrap_or_else(|| {
            json!({
                "source": { "kind": "background_task" },
                "outcome": "updated",
                "summary": "Background activity updated",
            })
        }),
    }
}

/// The id of the command that dispatches an offer as `message_id`.
pub fn command_id(message_id: &str) -> String {
    format!("provider-continuation:{message_id}")
}
