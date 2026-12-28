use serde::{Deserialize, Serialize};

use crate::ids::{MessageId, RunId, ThreadId, TurnItemId};

/// A message that shows as a user's in the conversation, with the start of
/// what it says and of its answer, so a client can name it before the page
/// that holds it is loaded.
///
/// The texts are as the server stored them, cut between two characters and
/// not in the address of a context link, so a client shows them as it does
/// the rows'.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadQuestion {
    /// With `source_item_id`, names the message's row, a
    /// [`ProjectedTurnItem`](super::ProjectedTurnItem).
    pub source_thread_id: ThreadId,
    pub source_item_id: TurnItemId,
    /// The run it belongs to. A message from before runs has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    /// `None` when the newer questions took the room there is for texts. Then
    /// every field below is empty too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// With `created_by` and `scheduled`, tells what an older server put
    /// ahead of a schedule's prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// Whether a scheduled task sent it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scheduled: bool,
    /// What it carries, for a message without words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<QuestionAttachment>,
    /// The last thing the agent wrote before the next question, or the plan
    /// it proposed when it wrote nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAttachment {
    /// Such as `image`.
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
}
