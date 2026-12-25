//! The `orchestration.dispatchCommand` inputs own mode applies, decoded as upstream's
//! `OrchestrationV2Command` schema decodes them: ids and keys trimmed and not blank, literals
//! checked.

use serde_json::{Map, Value};

use crate::turns::intake::{self, Create, Message};
use tern_server_threads_model::threads::dispatch::{Cause, Named, failed_error};
use tern_server_wire::Answer;
use tern_server_wire::schema::js_trim;

/// A decoded command for one thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub command_id: String,
    pub thread_id: String,
    pub kind: Kind,
}

pub use tern_server_threads_model::threads::decide::LimitRecoveryUpdate;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// `thread.metadata.update`: title, title regeneration, and/or usage-limit recovery.
    MetadataUpdate {
        title: Option<String>,
        regenerate_title: Option<bool>,
        /// `None` when omitted, `Some(None)` for `null`, `Some(Some(_))` for an object.
        limit_recovery: Option<Option<LimitRecoveryUpdate>>,
    },
    Archive,
    Unarchive,
    Pin {
        order_key: Option<String>,
    },
    Unpin,
    PinReorder {
        order_key: String,
    },
    ActiveReorder {
        order_key: String,
    },
    Visit {
        visited_at: String,
        opened: bool,
        search_query: Option<String>,
    },
    MarkUnread,
    Delete {
        only_if_unused: bool,
    },
    RuntimeModeSet {
        runtime_mode: String,
    },
    InteractionModeSet {
        interaction_mode: String,
    },
    Settle {
        expected_latest_run_id: Option<String>,
        settled_at: Option<String>,
    },
    Unsettle {
        /// `None` when absent, `Some(None)` for an explicit `null`.
        restore_unsettled_at: Option<Option<String>>,
    },
    Snooze {
        snoozed_until: String,
    },
    Unsnooze,
    /// `thread.create`.
    Create(Box<Create>),
    /// `message.dispatch` of a user's message with nothing attached.
    Message(Box<Message>),
    /// `thread.model-selection.set` on the thread's provider instance. The transition the
    /// provider plans is read before the command is decided (`turns::selection`).
    ModelSelectionSet {
        model_selection: Value,
        plan: Option<crate::turns::selection::Plan>,
        /// MCP checked which options the target already held before dispatch.
        expected_selection: Option<Value>,
    },
    /// `runtime-request.respond` with a decision or answers.
    RuntimeRequestRespond {
        request_id: String,
        decision: Option<String>,
        answers: Option<Value>,
        steer: Option<tern_server_threads_model::turns::steer::Facts>,
    },
    /// `thread.stop`.
    Stop {
        reason: Option<String>,
        /// `stopDelegatedTasks`: the thread's delegated tasks stop after it (not `false`).
        stop_delegated: bool,
        /// A cancel of the parent's task (parent thread, task) that this Stop of its child
        /// carries: the marker of the run it stopped commits with it (`cancelDelegatedTask`).
        cancels: Option<(String, String)>,
    },
    /// The MCP interrupt. The public command decoder does not accept `run.interrupt`.
    InterruptRun {
        run_id: Option<String>,
        reason: String,
    },
    /// `subagent.stop` on one provider-native task.
    SubagentStop {
        run_id: String,
        subagent_id: String,
    },
    /// `queue.resume`, or `queued-run.start` with the run to start.
    QueueResume {
        run_id: Option<String>,
    },
    /// `queued-run.cancel`.
    QueuedRunCancel {
        run_id: String,
    },
    /// `queued-message.promote-to-steer`.
    PromoteToSteer {
        queued_run_id: String,
        target_run_id: String,
        /// What the steer needs from the provider, asked before it is decided.
        facts: Option<crate::turns::steer::Facts>,
    },
    /// `queued-run.edit` of the text, and of the composer context when it is sent.
    QueuedRunEdit {
        run_id: String,
        text: String,
        context: Option<Value>,
    },
    /// `thread.background-work.settle`, which only the `provider-turn.interrupt` effect sends.
    CheckpointRollback {
        restore_files: Option<bool>,
        scope_id: String,
        checkpoint_id: String,
    },
    /// `checkpoint.rollback.fail`, which only the server sends.
    RollbackFail {
        request_id: String,
        message: String,
    },
    BackgroundWorkSettle {
        provider_thread_id: String,
        provider_turn_id: String,
        /// The run Stop reached, which can be later than the turn's. `None` after an explicit
        /// interrupt, and for a Stop an earlier version queued.
        stopped_run_id: Option<String>,
    },
    /// `runtime-request.delivery.fail`, which only the `runtime-request.respond` effect sends.
    DeliveryFail {
        request_id: String,
    },
    /// `thread.fork`; the command's thread is the new one.
    Fork(Box<Fork>),
    /// `thread.auto-settle`, which only the settlement sweep sends (`settlement`).
    AutoSettle {
        /// The thread's `updatedAt` when the sweep read it.
        snapshot_at: String,
        settled_at: Option<String>,
    },
    /// `thread.pull-request.watch`, which an agent's watch tools send (`watches`).
    PullRequestWatch(Box<super::watches::WatchRequest>),
    /// `thread.pull-request-watch.sync`, which only the watch reactor sends.
    PullRequestWatchSync(Box<super::watches::WatchSync>),
    /// `thread.pull-request-watch.checks-reopen`, which only the sync reactor sends.
    PullRequestWatchChecksReopen,
    /// `thread.pull-request-link.sync`, which only the sync reactor sends.
    PullRequestLinkSync(Box<super::watches::LinkSync>),
}

impl Command {
    /// The command's `type`.
    pub fn kind_name(&self) -> &'static str {
        match &self.kind {
            Kind::MetadataUpdate { .. } => "thread.metadata.update",
            Kind::Archive => "thread.archive",
            Kind::Unarchive => "thread.unarchive",
            Kind::Pin { .. } => "thread.pin",
            Kind::Unpin => "thread.unpin",
            Kind::PinReorder { .. } => "thread.pin.reorder",
            Kind::ActiveReorder { .. } => "thread.active.reorder",
            Kind::Visit { .. } => "thread.visit",
            Kind::MarkUnread => "thread.mark-unread",
            Kind::Delete { .. } => "thread.delete",
            Kind::RuntimeModeSet { .. } => "thread.runtime-mode.set",
            Kind::InteractionModeSet { .. } => "thread.interaction-mode.set",
            Kind::Settle { .. } => "thread.settle",
            Kind::Unsettle { .. } => "thread.unsettle",
            Kind::Snooze { .. } => "thread.snooze",
            Kind::Unsnooze => "thread.unsnooze",
            Kind::Create(_) => "thread.create",
            Kind::Message(_) => "message.dispatch",
            Kind::ModelSelectionSet { .. } => "thread.model-selection.set",
            Kind::RuntimeRequestRespond { .. } => "runtime-request.respond",
            Kind::Stop { .. } => "thread.stop",
            Kind::InterruptRun { .. } => "run.interrupt",
            Kind::SubagentStop { .. } => "subagent.stop",
            Kind::QueueResume { run_id: None } => "queue.resume",
            Kind::QueueResume { run_id: Some(_) } => "queued-run.start",
            Kind::QueuedRunCancel { .. } => "queued-run.cancel",
            Kind::PromoteToSteer { .. } => "queued-message.promote-to-steer",
            Kind::QueuedRunEdit { .. } => "queued-run.edit",
            Kind::CheckpointRollback { .. } => "checkpoint.rollback",
            Kind::RollbackFail { .. } => "checkpoint.rollback.fail",
            Kind::BackgroundWorkSettle { .. } => "thread.background-work.settle",
            Kind::DeliveryFail { .. } => "runtime-request.delivery.fail",
            Kind::AutoSettle { .. } => "thread.auto-settle",
            Kind::Fork(_) => "thread.fork",
            Kind::PullRequestWatch(_) => "thread.pull-request.watch",
            Kind::PullRequestWatchSync(_) => "thread.pull-request-watch.sync",
            Kind::PullRequestWatchChecksReopen => "thread.pull-request-watch.checks-reopen",
            Kind::PullRequestLinkSync(_) => "thread.pull-request-link.sync",
        }
    }

    /// As its receipt names it.
    pub(crate) fn named(&self) -> Named<'_> {
        Named {
            command_id: &self.command_id,
            command_type: self.kind_name(),
            thread_id: &self.thread_id,
        }
    }

    /// The error it fails with, and why.
    pub(crate) fn cause(&self, why: Option<String>) -> Cause {
        Cause::dispatch(&self.command_id, self.kind_name(), why.map(Value::String))
    }

    /// The answer when it fails before it is decided.
    pub(crate) fn failed(&self, why: String) -> Answer {
        Answer::Exit(Err(failed_error(&self.command_id, self.kind_name(), why)))
    }

    /// The message the command dispatches: a message's own, or the wake a watch sync sends.
    pub fn message_mut(&mut self) -> Option<&mut super::super::turns::intake::Message> {
        match &mut self.kind {
            Kind::Message(message) => Some(message),
            Kind::PullRequestWatchSync(sync) => sync.wake.as_deref_mut(),
            _ => None,
        }
    }
}

/// `thread.fork`: the thread it copies and where.
pub use tern_server_threads_model::turns::fork::Fork;

/// The fields of `thread.fork` own mode applies.
const FORK_FIELDS: &[&str] = &[
    "type",
    "commandId",
    "createdBy",
    "creationSource",
    "sourceThreadId",
    "targetThreadId",
    "sourcePoint",
    "title",
    "sideChat",
];

/// `OrchestrationV2Actor` and `OrchestrationV2CreationSource`.
const ACTORS: &[&str] = &["user", "agent", "system"];
const SOURCES: &[&str] = &["web", "mobile", "mcp", "provider", "server"];

/// Why an input is not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Not a command upstream's schema takes. tern never sends one.
    Invalid {
        command_id: String,
        command_type: String,
    },
    /// A command upstream takes that own mode does not apply yet, or a field of one.
    NotApplied {
        command_id: String,
        command_type: String,
        what: String,
    },
}

const RUNTIME_MODES: &[&str] = &[
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];
const INTERACTION_MODES: &[&str] = &["default", "plan"];
/// `ProviderApprovalDecision`.
const APPROVAL_DECISIONS: &[&str] = &[
    "accept",
    "acceptForSession",
    "acceptAlways",
    "decline",
    "cancel",
];

/// Fields of `thread.metadata.update` own mode does not apply, with the PR that brings them.
const METADATA_NOT_APPLIED: &[&str] = &[
    "branch",
    "worktreePath",
    "expectedWorktreePath",
    "expectedBranch",
    "continuation",
    "expectedEmpty",
    "linkedPullRequest",
];

/// `TrimmedNonEmptyString` and the ids made from it.
fn trimmed(object: &Map<String, Value>, key: &str) -> Option<String> {
    let text = js_trim(object.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

pub fn decode(input: &Value) -> Result<Command, Refused> {
    let object = input.as_object();
    let field = |key: &str| object.and_then(|object| object.get(key));
    let command_id = object
        .and_then(|object| trimmed(object, "commandId"))
        .unwrap_or_default();
    let command_type = field("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let invalid = || Refused::Invalid {
        command_id: command_id.clone(),
        command_type: command_type.clone(),
    };
    let not_applied = |what: String| Refused::NotApplied {
        command_id: command_id.clone(),
        command_type: command_type.clone(),
        what,
    };
    let Some(object) = object else {
        return Err(invalid());
    };
    // A fork's thread is the one it makes.
    let thread_key = if command_type == "thread.fork" {
        "targetThreadId"
    } else {
        "threadId"
    };
    let (Some(thread_id), false) = (trimmed(object, thread_key), command_id.is_empty()) else {
        return Err(match command_type.as_str() {
            "thread.metadata.update"
            | "thread.archive"
            | "thread.unarchive"
            | "thread.pin"
            | "thread.unpin"
            | "thread.pin.reorder"
            | "thread.active.reorder"
            | "thread.visit"
            | "thread.mark-unread"
            | "thread.delete"
            | "thread.runtime-mode.set"
            | "thread.interaction-mode.set"
            | "thread.settle"
            | "thread.unsettle"
            | "thread.snooze"
            | "thread.unsnooze"
            | "thread.create"
            | "message.dispatch"
            | "runtime-request.respond"
            | "thread.stop"
            | "subagent.stop"
            | "queue.resume"
            | "queued-run.start"
            | "queued-run.cancel"
            | "queued-run.edit"
            | "queued-message.promote-to-steer"
            | "checkpoint.rollback"
            | "thread.project.adopt-folder"
            | "thread.fork" => invalid(),
            _ => not_applied(format!("`{command_type}`")),
        });
    };
    let optional_trimmed = |key: &str| match object.get(key) {
        None => Ok(None),
        Some(_) => trimmed(object, key).map(Some).ok_or_else(invalid),
    };
    let literal = |key: &str, allowed: &[&str]| match object.get(key).and_then(Value::as_str) {
        Some(value) if allowed.contains(&value) => Ok(value.to_owned()),
        _ => Err(invalid()),
    };
    let string = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(invalid)
    };
    let boolean = |key: &str| match object.get(key) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(invalid()),
    };
    let kind = match command_type.as_str() {
        "thread.metadata.update" => {
            if let Some(key) = METADATA_NOT_APPLIED
                .iter()
                .find(|key| object.contains_key(**key))
            {
                return Err(not_applied(format!("`{key}` of `thread.metadata.update`")));
            }
            let title = optional_trimmed("title")?;
            let regenerate_title = match object.get("regenerateTitle") {
                None => None,
                Some(Value::Bool(value)) => Some(*value),
                Some(_) => return Err(invalid()),
            };
            if title.is_some() && regenerate_title == Some(true) {
                return Err(not_applied(
                    "`regenerateTitle` with a title in `thread.metadata.update`".to_owned(),
                ));
            }
            let limit_recovery = match object.get("limitRecovery") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(Value::Object(recovery)) => {
                    let run_id = trimmed(recovery, "runId").ok_or_else(invalid)?;
                    let reset_at = recovery
                        .get("resetAt")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .ok_or_else(invalid)?;
                    let auto_resume = match recovery.get("autoResume") {
                        None => None,
                        Some(Value::Bool(value)) => Some(*value),
                        Some(_) => return Err(invalid()),
                    };
                    let snooze = match recovery.get("snooze") {
                        None => None,
                        Some(Value::Bool(value)) => Some(*value),
                        Some(_) => return Err(invalid()),
                    };
                    if auto_resume.is_none() && snooze.is_none() {
                        return Err(invalid());
                    }
                    Some(Some(LimitRecoveryUpdate {
                        run_id,
                        reset_at,
                        auto_resume,
                        snooze,
                    }))
                }
                Some(_) => return Err(invalid()),
            };
            if title.is_none() && regenerate_title != Some(true) && limit_recovery.is_none() {
                return Err(not_applied(
                    "`thread.metadata.update` without a title".to_owned(),
                ));
            }
            Kind::MetadataUpdate {
                title,
                regenerate_title,
                limit_recovery,
            }
        }
        "thread.pull-request.watch" => Kind::PullRequestWatch(Box::new(
            super::watches::WatchRequest::decode(object).ok_or_else(invalid)?,
        )),
        "thread.archive" => Kind::Archive,
        "thread.unarchive" => Kind::Unarchive,
        "thread.pin" => Kind::Pin {
            order_key: optional_trimmed("orderKey")?,
        },
        "thread.unpin" => Kind::Unpin,
        "thread.pin.reorder" => Kind::PinReorder {
            order_key: trimmed(object, "orderKey").ok_or_else(invalid)?,
        },
        "thread.active.reorder" => Kind::ActiveReorder {
            order_key: trimmed(object, "orderKey").ok_or_else(invalid)?,
        },
        "thread.visit" => {
            let search_query = match object.get("searchQuery") {
                None => None,
                Some(Value::String(query)) if tern_server_wire::schema::utf16_len(query) <= 200 => {
                    Some(query.clone())
                }
                Some(_) => return Err(invalid()),
            };
            Kind::Visit {
                visited_at: string("visitedAt")?,
                opened: boolean("opened")?,
                search_query,
            }
        }
        "thread.mark-unread" => Kind::MarkUnread,
        "thread.delete" => Kind::Delete {
            only_if_unused: boolean("onlyIfUnused")?,
        },
        "thread.runtime-mode.set" => Kind::RuntimeModeSet {
            runtime_mode: literal("runtimeMode", RUNTIME_MODES)?,
        },
        "thread.interaction-mode.set" => Kind::InteractionModeSet {
            interaction_mode: literal("interactionMode", INTERACTION_MODES)?,
        },
        "thread.settle" => Kind::Settle {
            expected_latest_run_id: optional_trimmed("expectedLatestRunId")?,
            settled_at: match object.get("settledAt") {
                None => None,
                Some(Value::String(at)) if super::thread::parse_millis(at).is_some() => {
                    Some(at.clone())
                }
                Some(_) => return Err(invalid()),
            },
        },
        "thread.unsettle" => {
            literal("reason", &["user"])?;
            Kind::Unsettle {
                restore_unsettled_at: match object.get("restoreUnsettledAt") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(Value::String(at)) => Some(Some(at.clone())),
                    Some(_) => return Err(invalid()),
                },
            }
        }
        "thread.snooze" => Kind::Snooze {
            snoozed_until: string("snoozedUntil")?,
        },
        "thread.unsnooze" => {
            literal("reason", &["user"])?;
            Kind::Unsnooze
        }
        // Upstream moved it to the commands only the server sends (`ScratchThreadPromotion`), so
        // its `dispatchCommand` schema refuses it.
        "thread.project.adopt-folder" => return Err(invalid()),
        "thread.create" => match intake::decode_create(object) {
            Ok(create) => Kind::Create(Box::new(create)),
            Err(None) => return Err(invalid()),
            Err(Some(what)) => return Err(not_applied(what)),
        },
        "message.dispatch" => match intake::decode_message(object) {
            Ok(message) => Kind::Message(Box::new(message)),
            Err(None) => return Err(invalid()),
            Err(Some(what)) => return Err(not_applied(what)),
        },
        "thread.model-selection.set" => match intake::model_selection(field("modelSelection")) {
            Ok(model_selection) => Kind::ModelSelectionSet {
                model_selection,
                plan: None,
                expected_selection: None,
            },
            Err(None) => return Err(invalid()),
            Err(Some(what)) => return Err(not_applied(what)),
        },
        "runtime-request.respond" => {
            let decision = match object.get("decision") {
                None => None,
                Some(_) => Some(literal("decision", APPROVAL_DECISIONS)?),
            };
            let answers = match object.get("answers") {
                None => None,
                Some(Value::Object(answers)) => Some(Value::Object(answers.clone())),
                Some(_) => return Err(invalid()),
            };
            if object.contains_key("feedback") {
                return Err(not_applied(
                    "feedback on an approval, which tern does not send".to_owned(),
                ));
            }
            if object.contains_key("attachmentsByQuestionId") {
                return Err(not_applied(
                    "files attached to an answer (PR 13)".to_owned(),
                ));
            }
            Kind::RuntimeRequestRespond {
                request_id: trimmed(object, "requestId").ok_or_else(invalid)?,
                decision,
                answers,
                steer: None,
            }
        }
        "thread.stop" => {
            let reason = match object.get("reason") {
                None => None,
                Some(Value::String(reason)) => Some(reason.clone()),
                Some(_) => return Err(invalid()),
            };
            let stop_delegated = match object.get("stopDelegatedTasks") {
                None => true,
                Some(Value::Bool(stop)) => *stop,
                Some(_) => return Err(invalid()),
            };
            Kind::Stop {
                reason,
                stop_delegated,
                cancels: None,
            }
        }
        "subagent.stop" => Kind::SubagentStop {
            run_id: trimmed(object, "runId").ok_or_else(invalid)?,
            subagent_id: trimmed(object, "subagentId").ok_or_else(invalid)?,
        },
        "queue.resume" => Kind::QueueResume { run_id: None },
        "queued-run.start" => Kind::QueueResume {
            run_id: Some(trimmed(object, "runId").ok_or_else(invalid)?),
        },
        "queued-run.cancel" => Kind::QueuedRunCancel {
            run_id: trimmed(object, "runId").ok_or_else(invalid)?,
        },
        "queued-run.edit" => {
            if let Some(key) = ["modelSelection", "attachments"]
                .iter()
                .find(|key| object.contains_key(**key))
            {
                return Err(not_applied(format!("`{key}` of `queued-run.edit`")));
            }
            let context = match object.get("context") {
                None => None,
                Some(context) => match crate::composer_context::decode(context) {
                    Ok(context) => Some(context),
                    Err(None) => return Err(invalid()),
                    Err(Some(what)) => return Err(not_applied(what)),
                },
            };
            Kind::QueuedRunEdit {
                run_id: trimmed(object, "runId").ok_or_else(invalid)?,
                text: string("text")?,
                context,
            }
        }
        "queued-message.promote-to-steer" => Kind::PromoteToSteer {
            queued_run_id: trimmed(object, "queuedRunId").ok_or_else(invalid)?,
            target_run_id: trimmed(object, "targetRunId").ok_or_else(invalid)?,
            facts: None,
        },
        "checkpoint.rollback" => Kind::CheckpointRollback {
            restore_files: match object.get("restoreFiles") {
                None => None,
                Some(Value::Bool(value)) => Some(*value),
                Some(_) => return Err(invalid()),
            },
            scope_id: trimmed(object, "scopeId").ok_or_else(invalid)?,
            checkpoint_id: trimmed(object, "checkpointId").ok_or_else(invalid)?,
        },
        "thread.fork" => {
            let point = match object.get("sourcePoint") {
                Some(Value::Object(point)) => point,
                _ => return Err(invalid()),
            };
            let point_fields: &[&str] = match point.get("type").and_then(Value::as_str) {
                Some("latest_stable") => &[],
                Some("run") => &["runId"],
                Some("checkpoint") => &["checkpointId"],
                _ => return Err(invalid()),
            };
            let mut source_point = Map::new();
            source_point.insert("type".into(), point["type"].clone());
            for key in point_fields {
                source_point.insert(
                    (*key).into(),
                    trimmed(point, key).ok_or_else(invalid)?.into(),
                );
            }
            let side_chat = boolean("sideChat")?;
            let title = optional_trimmed("title")?;
            let created_by = literal("createdBy", ACTORS)?;
            let creation_source = literal("creationSource", SOURCES)?;
            let source_thread_id = trimmed(object, "sourceThreadId").ok_or_else(invalid)?;
            if let Some(key) = object
                .keys()
                .find(|key| !FORK_FIELDS.contains(&key.as_str()))
            {
                return Err(not_applied(format!("`{key}` of `thread.fork`")));
            }
            Kind::Fork(Box::new(Fork {
                source_thread_id,
                source_point: Value::Object(source_point),
                title,
                created_by,
                creation_source,
                side_chat,
            }))
        }
        other => return Err(not_applied(format!("`{other}`"))),
    };
    Ok(Command {
        command_id,
        thread_id,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ids_and_keys_are_trimmed_as_the_schema_decodes_them() {
        let command = decode(&json!({
            "type": "thread.pin.reorder",
            "commandId": " c ",
            "threadId": "\tt\n",
            "orderKey": " a0 ",
        }))
        .unwrap();
        assert_eq!(command.command_id, "c");
        assert_eq!(command.thread_id, "t");
        assert_eq!(
            command.kind,
            Kind::PinReorder {
                order_key: "a0".to_owned()
            }
        );
    }

    #[test]
    fn metadata_fields_own_mode_does_not_apply_are_refused() {
        let refused = decode(&json!({
            "type": "thread.metadata.update",
            "commandId": "c",
            "threadId": "t",
            "title": "New",
            "branch": "main",
        }))
        .unwrap_err();
        assert!(matches!(refused, Refused::NotApplied { .. }));
    }

    #[test]
    fn limit_recovery_metadata_updates_decode_objects_and_null() {
        let update = decode(&json!({
            "type": "thread.metadata.update",
            "commandId": "c",
            "threadId": "t",
            "limitRecovery": { "runId": " r ", "resetAt": "2026-12-02T00:00:00.000Z", "snooze": true },
        }))
        .unwrap();
        assert_eq!(
            update.kind,
            Kind::MetadataUpdate {
                title: None,
                regenerate_title: None,
                limit_recovery: Some(Some(LimitRecoveryUpdate {
                    run_id: "r".to_owned(),
                    reset_at: "2026-12-02T00:00:00.000Z".to_owned(),
                    auto_resume: None,
                    snooze: Some(true),
                })),
            }
        );

        let cleared = decode(&json!({
            "type": "thread.metadata.update",
            "commandId": "c",
            "threadId": "t",
            "limitRecovery": null,
        }))
        .unwrap();
        assert_eq!(
            cleared.kind,
            Kind::MetadataUpdate {
                title: None,
                regenerate_title: None,
                limit_recovery: Some(None),
            }
        );

        let empty_recovery = decode(&json!({
            "type": "thread.metadata.update",
            "commandId": "c",
            "threadId": "t",
            "limitRecovery": { "runId": "r", "resetAt": "2026-12-02T00:00:00.000Z" },
        }))
        .unwrap_err();
        assert!(matches!(empty_recovery, Refused::Invalid { .. }));
    }

    #[test]
    fn an_explicit_null_anchor_is_kept_apart_from_a_missing_one() {
        let command = |extra: Value| {
            let mut input = json!({ "type": "thread.unsettle", "commandId": "c", "threadId": "t", "reason": "user" });
            input
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            decode(&input).unwrap().kind
        };
        assert_eq!(
            command(json!({})),
            Kind::Unsettle {
                restore_unsettled_at: None
            }
        );
        assert_eq!(
            command(json!({ "restoreUnsettledAt": null })),
            Kind::Unsettle {
                restore_unsettled_at: Some(None)
            }
        );
    }
}
