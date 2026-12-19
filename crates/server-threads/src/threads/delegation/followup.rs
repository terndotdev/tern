//! `mayStartSubagentFollowup`, `recordSubagentFollowup` and `followUpOwnerRun`.
//! Read the parent under the same writer that commits the child's message.
//!
//! What they decide is `tern-server-threads-model`'s `threads::delegation::followup`; this
//! module reads the records through `Store` and names the new task's node and turn item.

use tern_server_threads_model::threads::delegation::followup::{self as decide, Gap, Sent};

use super::completion::Store;
use super::{Record, Thread, Transaction, ids, intake::Message};
use crate::threads::decide::Event;

pub(crate) use tern_server_threads_model::threads::delegation::followup::Owner;

/// What ownership reads of `message`.
fn sent(message: &Message) -> Sent<'_> {
    Sent {
        message_id: &message.message_id,
        text: &message.text,
        attachments: &message.attachments,
        created_by: &message.created_by,
        creation_source: &message.creation_source,
        notification: message.notification.as_ref(),
        sender_thread_id: message.sender_thread_id.as_deref(),
        scheduled: message.scheduled_task_id.is_some(),
        restart_continuation: message.restart_continuation_of.is_some(),
        usage_limit_continuation: message.usage_limit_continuation_of.is_some(),
    }
}

/// The task `message` continues, `None` when it starts none.
pub(crate) fn owner(
    tx: &Transaction<'_>,
    child: &Thread,
    message: &Message,
    runs: &[Record],
    source: Option<&Record>,
) -> rusqlite::Result<Option<Owner>> {
    decide::owner(&mut Store(tx), child, &sent(message), runs, source)
}

/// `recordSubagentFollowup` for the message `command` sends.
pub(crate) fn record(
    owner: &Owner,
    tx: &Transaction<'_>,
    command: &str,
    message: &Message,
    driver: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<()> {
    decide::record(
        &mut Store(tx),
        owner,
        &sent(message),
        driver,
        &ids::delegated_task_node(command),
        &ids::delegated_task_item(command),
        events,
    )?
    .map_err(|gap| match gap {
        Gap::Run => rusqlite::Error::QueryReturnedNoRows,
        Gap::Ids => rusqlite::Error::InvalidQuery,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Replay the ownership decisions from UPSTREAM_REF 9677111b, Orchestrator.ts
    /// (mayStartSubagentFollowup and the sender and attempt guards in recordSubagentFollowup).
    #[test]
    fn matches_the_recorded_follow_up_policy() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("followup.json")).unwrap();
        for case in cases {
            let command = &case["command"];
            let field = |key: &str| command[key].as_str().map(str::to_owned);
            let mut message =
                super::super::follow::wake_message("m".into(), "previous", &json!(1), &[]);
            message.delegated_completion = None;
            message.created_by = field("createdBy").unwrap();
            message.creation_source = field("creationSource").unwrap();
            message.text = field("text").unwrap();
            message.sender_thread_id = field("senderThreadId");
            message.scheduled_task_id = field("scheduledTaskId");
            message.restart_continuation_of = field("restartContinuationOfRunId");
            message.usage_limit_continuation_of = field("usageLimitContinuationOfRunId");
            message.notification = command.get("notification").cloned();
            let kind = match case["type"].as_str() {
                Some("run.created") => "run.created",
                Some("run-attempt.created") => "run-attempt.created",
                Some("message.updated") => "message.updated",
                _ => panic!("unknown event"),
            };
            let event = Event {
                kind,
                payload: crate::turns::schemas::ordered(&[
                    ("id", json!("run")),
                    ("runId", json!("run")),
                ]),
                ..Event::default()
            };
            assert_eq!(
                decide::allowed(&sent(&message), "parent")
                    && decide::starts_attempt(&[event], "run"),
                case["owns"],
                "{}",
                case["name"]
            );
        }
    }
}
