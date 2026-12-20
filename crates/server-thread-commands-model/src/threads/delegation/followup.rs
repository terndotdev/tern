//! Which task a message to a delegated child continues (`mayStartSubagentFollowup` and
//! `followUpOwnerRun`), and what recording it writes (`recordSubagentFollowup`): the run's tag
//! and, for a new task, the task, its node and the parent's turn item, reopening a cohort a
//! Stop ended.
//!
//! The records are read through `FollowUpReads`, under the same writer that commits the child's
//! message, each only when the decision reaches it.

use serde_json::{Value, json};
use tern_server_projection_model::thread::Thread;

use super::commands::CommandReads;
use super::{Record, at, delivery_value, event, run_event, run_with_cohort, task_with, text};
use crate::threads::control;
use crate::threads::plan::Event;
use crate::turns::commands::is_compaction;
use crate::turns::schemas;

/// What ownership reads of a message to the child.
#[derive(Debug, Clone, Copy)]
pub struct Sent<'a> {
    pub message_id: &'a str,
    pub text: &'a str,
    pub attachments: &'a [Value],
    pub created_by: &'a str,
    pub creation_source: &'a str,
    pub notification: Option<&'a Value>,
    pub sender_thread_id: Option<&'a str>,
    /// It comes from a scheduled task.
    pub scheduled: bool,
    /// It continues a run a restart cut short.
    pub restart_continuation: bool,
    /// It resumes a run a usage limit failed.
    pub usage_limit_continuation: bool,
}

/// The task a message to the child continues.
#[derive(Debug, Clone, PartialEq)]
pub enum Owner {
    /// The task the child was forked for.
    Original,
    /// An open follow-up task.
    Continue(String),
    /// A new task, in the parent run that is under way or ran last.
    New(Box<NewTask>),
}

/// A new follow-up task: the original it copies, the parent run that owns it and its title.
#[derive(Debug, Clone, PartialEq)]
pub struct NewTask {
    pub original: Record,
    pub owner: Record,
    pub title: Value,
}

/// What recording a follow-up reads beyond the commands' reads.
pub trait FollowUpReads: CommandReads {
    /// The provider turn of the run's active attempt.
    fn provider_turn(
        &mut self,
        thread_id: &str,
        run: &Record,
    ) -> Result<Option<Record>, Self::Error>;
    /// `getNextTurnItemOrdinal`.
    fn next_item_ordinal(&mut self, thread_id: &str) -> Result<i64, Self::Error>;
}

/// A record a follow-up could not be written without.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    /// The run the message joined is neither in the events nor stored.
    Run,
    /// The original task names no thread, or the owner run no id.
    Ids,
}

/// `mayStartSubagentFollowup`: a message that may start a follow-up of its own.
pub fn allowed(message: &Sent<'_>, parent: &str) -> bool {
    if message.scheduled
        || message.restart_continuation
        || is_compaction(message.text, message.attachments)
    {
        return false;
    }
    if let Some(note) = message.notification {
        return note["source"]["kind"] != "monitor" || note["outcome"] != "updated";
    }
    message.created_by == "user"
        || message.usage_limit_continuation
        || (message.creation_source == "mcp"
            && message
                .sender_thread_id
                .is_none_or(|sender| sender == parent))
}

/// The task `message` continues, `None` when it starts none. `runs` are the child's; `source` is
/// the run an explicit continuation follows. The parent's tasks are read only for a subagent
/// forked from a node, and its runs only for a new task.
pub fn owner<R: FollowUpReads>(
    reads: &mut R,
    child: &Thread,
    message: &Sent<'_>,
    runs: &[Record],
    source: Option<&Record>,
) -> Result<Option<Owner>, R::Error> {
    let fork = at(&child.0, "forkedFrom");
    let Some(parent) = at(&child.0, "lineage")["parentThreadId"].as_str() else {
        return Ok(None);
    };
    if fork["type"] != "node" || (source.is_none() && !allowed(message, parent)) {
        return Ok(None);
    }
    let tasks = reads.tasks(parent)?;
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
    // A subagent the user started belongs to no run of the parent: every message continues its
    // one task, and none starts a follow-up that would wake the parent's agent.
    if at(original, "createdBy") == "user" {
        return Ok(Some(Owner::Original));
    }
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
    let parent_runs = reads.thread_runs(parent)?;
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

/// Whether `events` start an attempt of run `id`: a steer joined to one under way does not.
pub fn starts_attempt(events: &[Event], id: &str) -> bool {
    events.iter().any(|e| {
        (e.kind == "run.created" && at(&e.payload, "id") == id)
            || (e.kind == "run-attempt.created" && at(&e.payload, "runId") == id)
    })
}

/// `recordSubagentFollowup`: tags the run the message started with its task and, for a new task,
/// writes the task, its node and the parent's turn item (`task_node` and `task_item` are their
/// ids), reopening a cohort a Stop ended. The child's runs are read only when the events do not
/// hold the run, and the parent's provider turn and next ordinal only for a new task.
pub fn record<R: FollowUpReads>(
    reads: &mut R,
    owner: &Owner,
    message: &Sent<'_>,
    driver: &str,
    task_node: &str,
    task_item: &str,
    events: &mut Vec<Event>,
) -> Result<Result<(), Gap>, R::Error> {
    if matches!(owner, Owner::Original) {
        return Ok(Ok(()));
    }
    let Some(sent) = events
        .iter()
        .rev()
        .find(|e| e.kind == "message.updated" && at(&e.payload, "id") == message.message_id)
    else {
        return Ok(Ok(()));
    };
    let Some(id) = text(&sent.payload, "runId") else {
        return Ok(Ok(()));
    };
    // A steer joined to an existing attempt has no new task to complete.
    if !starts_attempt(events, id) {
        return Ok(Ok(()));
    }
    let now = sent.occurred_at.clone();
    let child = sent.thread_id.clone();
    let run = match events
        .iter()
        .rev()
        .find(|e| matches!(e.kind, "run.created" | "run.updated") && at(&e.payload, "id") == id)
    {
        Some(event) => event.payload.clone(),
        None => match reads
            .thread_runs(&child)?
            .into_iter()
            .find(|run| text(run, "id") == Some(id))
        {
            Some(run) => run,
            None => return Ok(Err(Gap::Run)),
        },
    };
    if text(&run, "delegatedTaskId").is_some() {
        return Ok(Ok(()));
    }
    let task_id = match owner {
        Owner::Original => return Ok(Ok(())),
        Owner::Continue(task) => task.clone(),
        Owner::New(_) => task_node.to_owned(),
    };
    let tagged = schemas::with(&run, &[("delegatedTaskId", json!(task_id))], schemas::RUN);
    let update = run_event(&child, tagged, &now);
    let Owner::New(new) = owner else {
        if let Some(created) = events
            .iter_mut()
            .find(|event| event.kind == "run.created" && event.payload.get("id") == run.get("id"))
        {
            created.payload = update.payload;
        } else {
            events.push(update);
        }
        return Ok(Ok(()));
    };
    let owner = &new.owner;
    let (Some(parent), Some(owner_id)) = (text(&new.original, "threadId"), text(owner, "id"))
    else {
        return Ok(Err(Gap::Ids));
    };
    let root = &owner["rootNodeId"];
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
    let provider_turn = reads.provider_turn(parent, owner)?;
    // `getNextTurnItemOrdinal`; the write gives it its place in the run's range.
    let ordinal = reads.next_item_ordinal(parent)?;
    let item = schemas::ordered(&[
        ("id", json!(task_item)),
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
    Ok(Ok(()))
}
