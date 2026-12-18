//! `mayStartSubagentFollowup`, `recordSubagentFollowup` and `followUpOwnerRun`.
//! Read the parent under the same writer that commits the child's message.

use super::completion::{
    at, delivery_value, event, run_event, run_with_cohort, runs_of, task_with, tasks_of,
};
use super::{Event, Record, Thread, Transaction, Value, control, ids, intake::Message, json, text};
use crate::turns::{commands, rollback, schemas};

pub(crate) enum Owner {
    Original,
    Continue(String),
    New(Box<NewTask>),
}

pub(crate) struct NewTask {
    original: Record,
    owner: Record,
    title: Value,
}

fn allowed(message: &Message, parent: &str) -> bool {
    if message.scheduled_task_id.is_some()
        || message.restart_continuation_of.is_some()
        || commands::is_compaction(&message.text, &message.attachments)
    {
        return false;
    }
    if let Some(note) = &message.notification {
        return note["source"]["kind"] != "monitor" || note["outcome"] != "updated";
    }
    message.created_by == "user"
        || message.usage_limit_continuation_of.is_some()
        || (message.creation_source == "mcp"
            && message
                .sender_thread_id
                .as_deref()
                .is_none_or(|sender| sender == parent))
}

pub(crate) fn owner(
    tx: &Transaction<'_>,
    child: &Thread,
    message: &Message,
    runs: &[Record],
    source: Option<&Record>,
) -> rusqlite::Result<Option<Owner>> {
    let fork = at(&child.0, "forkedFrom");
    let Some(parent) = at(&child.0, "lineage")["parentThreadId"].as_str() else {
        return Ok(None);
    };
    if fork["type"] != "node" || (source.is_none() && !allowed(message, parent)) {
        return Ok(None);
    }
    let tasks = tasks_of(tx, parent)?;
    let linked = |task: &&Record| {
        at(task, "origin") == "app_owned" && at(task, "childThreadId") == child.id()
    };
    let Some(original) = tasks
        .iter()
        .filter(linked)
        .find(|t| at(t, "id") == &fork["nodeId"])
    else {
        return Ok(None);
    };
    let open = |task: &Record| at(task, "result").is_null() && at(task, "cancelledRunId").is_null();
    // A notification stays with the original until its result is stored.
    // An explicit continuation always follows its own source.
    if source.is_none() && at(original, "result").is_null() {
        return Ok(open(original).then_some(Owner::Original));
    }
    if source.is_some() || message.notification.is_some() {
        let tag = match source {
            Some(run) => text(run, "delegatedTaskId"),
            // This matches upstream on purpose (9677111b). Check only the
            // latest tag, even if an older task is open. Revisit on a pin bump.
            None => runs
                .iter()
                .rev()
                .find_map(|run| text(run, "delegatedTaskId")),
        };
        if let Some(id) = tag
            && tasks
                .iter()
                .filter(linked)
                .any(|task| text(task, "id") == Some(id) && open(task))
        {
            return Ok(Some(Owner::Continue(id.to_owned())));
        }
        if source.is_some() && tag.is_some() {
            return Ok(None);
        }
    }
    if open(original) {
        return Ok(Some(Owner::Original));
    }
    if source.is_some() {
        return Ok(None);
    }
    let parent_runs = runs_of(tx, parent)?;
    let Some(owner) = parent_runs
        .iter()
        .rev()
        .find(|run| control::is_active(run))
        .or_else(|| control::latest_executed(&parent_runs))
        .filter(|run| text(run, "rootNodeId").is_some())
    else {
        return Ok(None);
    };
    Ok(Some(Owner::New(Box::new(NewTask {
        original: original.clone(),
        owner: owner.clone(),
        title: at(&child.0, "title").clone(),
    }))))
}

fn starts_attempt(events: &[Event], id: &str) -> bool {
    events.iter().any(|e| {
        (e.kind == "run.created" && at(&e.payload, "id") == id)
            || (e.kind == "run-attempt.created" && at(&e.payload, "runId") == id)
    })
}

impl Owner {
    pub(crate) fn record(
        &self,
        tx: &Transaction<'_>,
        command: &str,
        message: &Message,
        driver: &str,
        events: &mut Vec<Event>,
    ) -> rusqlite::Result<()> {
        if matches!(self, Self::Original) {
            return Ok(());
        }
        let Some(sent) = events
            .iter()
            .rev()
            .find(|e| e.kind == "message.updated" && at(&e.payload, "id") == &message.message_id)
        else {
            return Ok(());
        };
        let Some(id) = text(&sent.payload, "runId") else {
            return Ok(());
        };
        // A steer joined to an existing attempt has no new task to complete.
        if !starts_attempt(events, id) {
            return Ok(());
        }
        let now = sent.occurred_at.clone();
        let child = sent.thread_id.clone();
        let run =
            match events.iter().rev().find(|e| {
                matches!(e.kind, "run.created" | "run.updated") && at(&e.payload, "id") == id
            }) {
                Some(event) => event.payload.clone(),
                None => runs_of(tx, &child)?
                    .into_iter()
                    .find(|run| text(run, "id") == Some(id))
                    .ok_or(rusqlite::Error::QueryReturnedNoRows)?,
            };
        if text(&run, "delegatedTaskId").is_some() {
            return Ok(());
        }
        let task_id = match self {
            Self::Original => return Ok(()),
            Self::Continue(task) => task.clone(),
            Self::New(_) => ids::delegated_task_node(command),
        };
        let tagged = schemas::with(&run, &[("delegatedTaskId", json!(task_id))], schemas::RUN);
        let update = run_event(&child, tagged, &now);
        let Self::New(new) = self else {
            if let Some(created) = events.iter_mut().find(|event| {
                event.kind == "run.created" && event.payload.get("id") == run.get("id")
            }) {
                created.payload = update.payload;
            } else {
                events.push(update);
            }
            return Ok(());
        };
        let owner = &new.owner;
        let parent = text(&new.original, "threadId").ok_or(rusqlite::Error::InvalidQuery)?;
        let root = &owner["rootNodeId"];
        let owner_id = text(owner, "id").ok_or(rusqlite::Error::InvalidQuery)?;
        if at(owner, "delegatedCompletion")["disposition"] == "stopped" {
            let mut cohort = owner["delegatedCompletion"].clone();
            cohort["disposition"] = json!("open");
            cohort["reopenedAfterStop"] = json!(true);
            events.push(run_event(parent, run_with_cohort(owner, cohort), &now));
        }
        events.push(update);
        let status = match text(&run, "status") {
            Some("queued") if at(&run, "queueHeld") == true => "idle",
            Some("queued") => "pending",
            _ => "running",
        };
        let instance = at(&run, "providerInstanceId");
        let provider = at(&run, "providerThreadId");
        let selection = at(&run, "modelSelection");
        let mut original = new.original.clone();
        original.remove("cancelledRunId");
        original.remove("progress");
        let task = task_with(
            &original,
            &[
                ("id", json!(task_id)),
                ("runId", json!(owner_id)),
                ("parentNodeId", root.clone()),
                ("createdBy", json!(message.created_by)),
                ("driver", json!(driver)),
                ("providerInstanceId", instance.clone()),
                ("providerThreadId", provider.clone()),
                ("model", selection["model"].clone()),
                ("modelSelection", selection.clone()),
                ("prompt", json!(message.text)),
                ("title", new.title.clone()),
                ("completionWake", json!("always")),
                ("completionDelivery", delivery_value("pending")),
                ("status", json!(status)),
                ("result", Value::Null),
                ("startedAt", json!(now)),
                ("completedAt", Value::Null),
                ("updatedAt", json!(now)),
            ],
        );
        let node = schemas::ordered(&[
            ("id", json!(task_id)),
            ("threadId", json!(parent)),
            ("runId", json!(owner_id)),
            ("parentNodeId", json!(root)),
            ("rootNodeId", root.clone()),
            ("kind", json!("subagent")),
            ("status", json!(status)),
            ("countsForRun", json!(false)),
            ("providerThreadId", provider.clone()),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("runtimeRequestId", Value::Null),
            ("checkpointScopeId", Value::Null),
            ("startedAt", json!(now)),
            ("completedAt", Value::Null),
        ]);
        let provider_turn = rollback::provider_turn_for_run(tx, parent, owner)?;
        // `getNextTurnItemOrdinal`; the write gives it its place in the run's range.
        let ordinal: i64 = tx
            .prepare_cached(
                "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1",
            )?
            .query_row([parent], |row| row.get(0))?;
        let item = schemas::ordered(&[
            ("id", json!(ids::delegated_task_item(command))),
            ("threadId", json!(parent)),
            ("runId", json!(owner_id)),
            ("nodeId", json!(task_id)),
            (
                "providerThreadId",
                owner.get("providerThreadId").cloned().unwrap_or_default(),
            ),
            (
                "providerTurnId",
                provider_turn
                    .as_ref()
                    .and_then(|turn| turn.get("id"))
                    .cloned()
                    .unwrap_or_default(),
            ),
            ("nativeItemRef", Value::Null),
            ("parentItemId", Value::Null),
            ("ordinal", json!(ordinal)),
            ("status", json!(status)),
            ("title", new.title.clone()),
            ("startedAt", json!(now)),
            ("completedAt", Value::Null),
            ("updatedAt", json!(now)),
            ("type", json!("subagent")),
            ("subagentId", json!(task_id)),
            ("origin", json!("app_owned")),
            ("driver", json!(driver)),
            ("providerInstanceId", json!(instance)),
            ("childThreadId", json!(child)),
            ("prompt", json!(message.text)),
            ("result", Value::Null),
        ]);

        for (kind, payload) in [
            ("node.updated", node),
            ("subagent.updated", task),
            ("turn-item.updated", item),
        ] {
            events.push(event(
                kind,
                parent,
                Some(owner_id),
                Some(&task_id),
                Some(driver),
                instance.as_str(),
                &now,
                payload,
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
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
                payload: schemas::ordered(&[("id", json!("run")), ("runId", json!("run"))]),
                ..Event::default()
            };
            assert_eq!(
                allowed(&message, "parent") && starts_attempt(&[event], "run"),
                case["owns"],
                "{}",
                case["name"]
            );
        }
    }
}
