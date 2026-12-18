//! Ending provider-native subagents from their stored rows, when nothing will report on them any
//! more: Stop, a lost process, a restart. Ported from `subagentProjection.ts`
//! (`endOrphanedNativeSubagent`, `endRunlessRootTurns`) and `Orchestrator.endNativeSubagentTrees`,
//! with what a single subagent's Stop requires of the task and the session it goes through.
//!
//! A native subagent's child thread has no runs: its turns hang off runless root nodes, which end
//! with the subagent. Each decision skips what an event already in `emitted` wrote.
//!
//! `tern-server-threads` reads the rows through `Reads`, in the order and under the conditions
//! the decisions ask for them, and commits the events they return.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::threads::plan::Event;

type Record = Map<String, Value>;

/// The rows ending native subagents reads. Each returns only open rows (`pending`, `running` or
/// `waiting`) where it says so, in the order it names.
pub trait Reads {
    type Error;

    /// A stored subagent.
    fn subagent(&mut self, subagent_id: &str) -> Result<Option<Record>, Self::Error>;

    /// A stored node.
    fn node(&mut self, node_id: &str) -> Result<Option<Record>, Self::Error>;

    /// The thread's open `subagent` item for the subagent, if any.
    fn open_subagent_item(
        &mut self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<Option<Record>, Self::Error>;

    /// The thread's open runless `root_turn` nodes, in stored order.
    fn open_runless_root_turns(&mut self, thread_id: &str) -> Result<Vec<Record>, Self::Error>;

    /// The node's open runless items, by ordinal.
    fn open_runless_items(
        &mut self,
        thread_id: &str,
        node_id: &str,
    ) -> Result<Vec<Record>, Self::Error>;

    /// The node's open provider turns with no run attempt, by ordinal.
    fn open_runless_provider_turns(
        &mut self,
        thread_id: &str,
        node_id: &str,
    ) -> Result<Vec<Record>, Self::Error>;

    /// Whether the thread is stored.
    fn thread_exists(&mut self, thread_id: &str) -> Result<bool, Self::Error>;

    /// The thread's open runless `subagent` items, by ordinal.
    fn open_runless_subagent_items(&mut self, thread_id: &str) -> Result<Vec<Record>, Self::Error>;

    /// The thread's runless provider-native subagents, by start time and then id.
    fn runless_native_subagents(&mut self, thread_id: &str) -> Result<Vec<Record>, Self::Error>;
}

fn text<'a>(payload: &'a Record, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

/// Whether a subagent, node or turn is still under way (`isOrchestrationV2WorkActive`).
pub fn active(payload: &Record) -> bool {
    super::children::active(payload.get("status").unwrap_or(&Value::Null))
}

/// Whether an event of `kind` in `emitted` already wrote the record `id` (`writtenIds`).
fn written(emitted: &[Event], kind: &str, id: &str) -> bool {
    emitted
        .iter()
        .any(|event| event.kind == kind && text(&event.payload, "id") == Some(id))
}

fn event(
    kind: &'static str,
    thread_id: &str,
    run_id: Option<&str>,
    node_id: &str,
    provider_instance_id: Option<&str>,
    now: &str,
    payload: Record,
) -> Event {
    Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run_id.map(str::to_owned),
        node_id: Some(node_id.to_owned()),
        provider_instance_id: provider_instance_id.map(str::to_owned),
        occurred_at: now.to_owned(),
        payload,
        ..Event::default()
    }
}

fn with(payload: &Record, changes: &[(&str, Value)]) -> Record {
    let mut out = payload.clone();
    for (key, value) in changes {
        out.insert((*key).to_owned(), value.clone());
    }
    out
}

/// `endOrphanedNativeSubagent`: a native subagent that will never report, its node and its item
/// on the parent thread ended with `status`.
pub fn end_orphaned<R: Reads>(
    reads: &mut R,
    subagent_id: &str,
    status: &str,
    now: &str,
    emitted: &[Event],
) -> Result<Vec<Event>, R::Error> {
    let Some(subagent) = reads.subagent(subagent_id)? else {
        return Ok(Vec::new());
    };
    if text(&subagent, "origin") != Some("provider_native") {
        return Ok(Vec::new());
    }
    let thread_id = text(&subagent, "threadId").unwrap_or_default();
    let run_id = text(&subagent, "runId");
    let instance = text(&subagent, "providerInstanceId");
    let node = reads.node(subagent_id)?;
    let item = reads.open_subagent_item(thread_id, subagent_id)?;
    let mut events = Vec::new();
    if active(&subagent) && !written(emitted, "subagent.updated", subagent_id) {
        let mut ended = event(
            "subagent.updated",
            thread_id,
            run_id,
            subagent_id,
            instance,
            now,
            with(
                &subagent,
                &[
                    ("status", json!(status)),
                    ("completedAt", json!(now)),
                    ("updatedAt", json!(now)),
                ],
            ),
        );
        ended.driver = text(&subagent, "driver").map(str::to_owned);
        events.push(ended);
    }
    if let Some(node) = node
        && active(&node)
        && !written(emitted, "node.updated", subagent_id)
    {
        events.push(event(
            "node.updated",
            thread_id,
            run_id,
            subagent_id,
            instance,
            now,
            with(
                &node,
                &[("status", json!(status)), ("completedAt", json!(now))],
            ),
        ));
    }
    if let Some(item) = item
        && !written(
            emitted,
            "turn-item.updated",
            text(&item, "id").unwrap_or_default(),
        )
    {
        events.push(event(
            "turn-item.updated",
            thread_id,
            run_id,
            subagent_id,
            instance,
            now,
            with(
                &item,
                &[
                    ("status", json!(status)),
                    ("completedAt", json!(now)),
                    ("updatedAt", json!(now)),
                ],
            ),
        ));
    }
    Ok(events)
}

/// The status an open runless item ends with: a command or dynamic tool call that never
/// finished failed, whatever ended its subagent.
fn item_status<'a>(kind: Option<&str>, status: &'a str) -> &'a str {
    if status == "completed" && matches!(kind, Some("command_execution" | "dynamic_tool")) {
        "failed"
    } else {
        status
    }
}

/// `endRunlessRootTurns`: a native subagent's thread's open runless root turns, their runless
/// items and provider turns, ended with `status`.
pub fn end_runless_root_turns<R: Reads>(
    reads: &mut R,
    thread_id: &str,
    provider_instance_id: Option<&str>,
    status: &str,
    now: &str,
    emitted: &[Event],
) -> Result<Vec<Event>, R::Error> {
    let nodes = reads.open_runless_root_turns(thread_id)?;
    let mut events = Vec::new();
    for node in nodes {
        let node_id = text(&node, "id").unwrap_or_default().to_owned();
        let scoped = |kind, payload| {
            event(
                kind,
                thread_id,
                None,
                &node_id,
                provider_instance_id,
                now,
                payload,
            )
        };
        if !written(emitted, "node.updated", &node_id) {
            events.push(scoped(
                "node.updated",
                with(
                    &node,
                    &[("status", json!(status)), ("completedAt", json!(now))],
                ),
            ));
        }
        for item in reads.open_runless_items(thread_id, &node_id)? {
            if written(
                emitted,
                "turn-item.updated",
                text(&item, "id").unwrap_or_default(),
            ) {
                continue;
            }
            let kind = text(&item, "type");
            let mut changes = vec![
                ("status", json!(item_status(kind, status))),
                ("completedAt", json!(now)),
                ("updatedAt", json!(now)),
            ];
            if matches!(kind, Some("reasoning" | "assistant_message")) {
                changes.push(("streaming", json!(false)));
            }
            events.push(scoped("turn-item.updated", with(&item, &changes)));
        }
        for turn in reads.open_runless_provider_turns(thread_id, &node_id)? {
            if written(
                emitted,
                "provider-turn.updated",
                text(&turn, "id").unwrap_or_default(),
            ) {
                continue;
            }
            events.push(scoped(
                "provider-turn.updated",
                with(
                    &turn,
                    &[("status", json!(status)), ("completedAt", json!(now))],
                ),
            ));
        }
    }
    Ok(events)
}

/// A native subagent to end, as an item or a record names it (`DyingNativeSubagent`).
#[derive(Debug, Clone, PartialEq)]
pub struct Dying {
    pub subagent_id: String,
    pub origin: Option<String>,
    pub child_thread_id: Option<String>,
    pub provider_instance_id: Option<String>,
}

impl Dying {
    /// The subagent a `subagent` turn item stands for.
    pub fn of_item(item: &Record) -> Self {
        Self {
            subagent_id: text(item, "subagentId").unwrap_or_default().to_owned(),
            origin: text(item, "origin").map(str::to_owned),
            child_thread_id: text(item, "childThreadId").map(str::to_owned),
            provider_instance_id: text(item, "providerInstanceId").map(str::to_owned),
        }
    }

    /// `nativeSubagentRef`.
    pub fn of_record(subagent: &Record) -> Self {
        Self {
            subagent_id: text(subagent, "id").unwrap_or_default().to_owned(),
            origin: text(subagent, "origin").map(str::to_owned),
            child_thread_id: text(subagent, "childThreadId").map(str::to_owned),
            provider_instance_id: text(subagent, "providerInstanceId").map(str::to_owned),
        }
    }
}

/// `endNativeSubagentTrees`: each native subagent interrupted with its child thread's runless
/// turns, and the subagents it started there, which a provider can record on that thread. A
/// child thread in `child_thread_ids` was ended already and is not visited again.
pub fn end_trees<R: Reads>(
    reads: &mut R,
    dying: Vec<Dying>,
    child_thread_ids: &mut HashSet<String>,
    now: &str,
    events: &mut Vec<Event>,
) -> Result<(), R::Error> {
    let mut queue = dying;
    let mut next = 0;
    while next < queue.len() {
        let subagent = queue[next].clone();
        next += 1;
        let ended = end_orphaned(reads, &subagent.subagent_id, "interrupted", now, events)?;
        events.extend(ended);
        let Some(child) = subagent.child_thread_id.clone() else {
            continue;
        };
        if subagent.origin.as_deref() != Some("provider_native")
            || !child_thread_ids.insert(child.clone())
        {
            continue;
        }
        if !reads.thread_exists(&child)? {
            continue;
        }
        let ended = end_runless_root_turns(
            reads,
            &child,
            subagent.provider_instance_id.as_deref(),
            "interrupted",
            now,
            events,
        )?;
        events.extend(ended);
        for nested in reads.open_runless_subagent_items(&child)? {
            queue.push(Dying::of_item(&nested));
        }
        for nested in reads.runless_native_subagents(&child)? {
            queue.push(Dying::of_record(&nested));
        }
    }
    Ok(())
}

/// Whether Stop may end `task` on the run: a strong Claude task of the run's own thread, with
/// the native id its session knows it by.
pub fn stoppable(task: &Record, thread_id: &str, run_id: &str) -> bool {
    task["threadId"] == thread_id
        && task["runId"] == run_id
        && task["origin"] == "provider_native"
        && task["driver"] == "claudeAgent"
        && task["nativeTaskRef"]["strength"] == "strong"
        && task["nativeTaskRef"]["nativeId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
}

/// The session a Stop of `task` goes through: the run's Claude provider thread on the same
/// thread and instance as the task, by its session id.
pub fn owning_session<'a>(
    provider_thread: &'a Record,
    thread_id: &str,
    task: &Record,
) -> Option<&'a str> {
    if provider_thread["appThreadId"] == thread_id
        && provider_thread["driver"] == "claudeAgent"
        && provider_thread["providerInstanceId"] == task["providerInstanceId"]
    {
        provider_thread["providerSessionId"].as_str()
    } else {
        None
    }
}

/// Whether `current` is still the task a Stop was sent for: the same start, run and native task.
pub fn same_task(current: &Record, task: &Record) -> bool {
    current["startedAt"] == task["startedAt"]
        && current["runId"] == task["runId"]
        && current["nativeTaskRef"] == task["nativeTaskRef"]
}
