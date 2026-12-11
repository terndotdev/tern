//! Ending provider-native subagents from their stored rows, when nothing will report on them any
//! more: Stop, a lost process, a restart. Ported from `subagentProjection.ts`
//! (`endOrphanedNativeSubagent`, `endRunlessRootTurns`) and `Orchestrator.endNativeSubagentTrees`.
//!
//! A native subagent's child thread has no runs: its turns hang off runless root nodes, which end
//! with the subagent. Each helper skips what an event already in `emitted` wrote.

use std::collections::HashSet;

use rusqlite::{Transaction, params};
use serde_json::{Map, Value, json};

use crate::threads::decide::Event;

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

pub(crate) fn active(payload: &Map<String, Value>) -> bool {
    super::children::active(payload.get("status").unwrap_or(&Value::Null))
}

fn rows(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Map<String, Value>>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_map(params, |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|row| serde_json::from_str(&row).ok())
        .collect())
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
    payload: Map<String, Value>,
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

fn with(payload: &Map<String, Value>, changes: &[(&str, Value)]) -> Map<String, Value> {
    let mut out = payload.clone();
    for (key, value) in changes {
        out.insert((*key).to_owned(), value.clone());
    }
    out
}

/// A stored subagent.
pub(crate) fn read(
    transaction: &Transaction<'_>,
    subagent_id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    Ok(rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_subagents WHERE subagent_id = ?1",
        [subagent_id],
    )?
    .pop())
}

/// `endOrphanedNativeSubagent`: a native subagent that will never report, its node and its item
/// on the parent thread ended with `status`.
pub(crate) fn end_orphaned(
    transaction: &Transaction<'_>,
    subagent_id: &str,
    status: &str,
    now: &str,
    emitted: &[Event],
) -> rusqlite::Result<Vec<Event>> {
    let Some(subagent) = read(transaction, subagent_id)? else {
        return Ok(Vec::new());
    };
    if text(&subagent, "origin") != Some("provider_native") {
        return Ok(Vec::new());
    }
    let thread_id = text(&subagent, "threadId").unwrap_or_default();
    let run_id = text(&subagent, "runId");
    let instance = text(&subagent, "providerInstanceId");
    let node = rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE node_id = ?1",
        [subagent_id],
    )?
    .pop();
    let item = rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND type = 'subagent' \
           AND json_extract(payload_json, '$.subagentId') = ?2 \
           AND status IN ('pending', 'running', 'waiting') LIMIT 1",
        params![thread_id, subagent_id],
    )?
    .pop();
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

/// `endRunlessRootTurns`: a native subagent's thread's open runless root turns, their runless
/// items and provider turns, ended with `status`.
pub(crate) fn end_runless_root_turns(
    transaction: &Transaction<'_>,
    thread_id: &str,
    provider_instance_id: Option<&str>,
    status: &str,
    now: &str,
    emitted: &[Event],
) -> rusqlite::Result<Vec<Event>> {
    let nodes = rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes \
         WHERE thread_id = ?1 AND kind = 'root_turn' AND run_id IS NULL \
           AND status IN ('pending', 'running', 'waiting') ORDER BY rowid",
        [thread_id],
    )?;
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
        let items = rows(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND node_id = ?2 AND run_id IS NULL \
               AND status IN ('pending', 'running', 'waiting') ORDER BY ordinal",
            params![thread_id, node_id],
        )?;
        for item in items {
            if written(
                emitted,
                "turn-item.updated",
                text(&item, "id").unwrap_or_default(),
            ) {
                continue;
            }
            let kind = text(&item, "type");
            let item_status = if status == "completed"
                && matches!(kind, Some("command_execution" | "dynamic_tool"))
            {
                "failed"
            } else {
                status
            };
            let mut changes = vec![
                ("status", json!(item_status)),
                ("completedAt", json!(now)),
                ("updatedAt", json!(now)),
            ];
            if matches!(kind, Some("reasoning" | "assistant_message")) {
                changes.push(("streaming", json!(false)));
            }
            events.push(scoped("turn-item.updated", with(&item, &changes)));
        }
        let turns = rows(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND node_id = ?2 AND run_attempt_id IS NULL \
               AND status IN ('pending', 'running', 'waiting') ORDER BY ordinal",
            params![thread_id, node_id],
        )?;
        for turn in turns {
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
#[derive(Debug, Clone)]
pub(crate) struct Dying {
    pub subagent_id: String,
    pub origin: Option<String>,
    pub child_thread_id: Option<String>,
    pub provider_instance_id: Option<String>,
}

impl Dying {
    /// The subagent a `subagent` turn item stands for.
    pub fn of_item(item: &Map<String, Value>) -> Self {
        Self {
            subagent_id: text(item, "subagentId").unwrap_or_default().to_owned(),
            origin: text(item, "origin").map(str::to_owned),
            child_thread_id: text(item, "childThreadId").map(str::to_owned),
            provider_instance_id: text(item, "providerInstanceId").map(str::to_owned),
        }
    }

    /// `nativeSubagentRef`.
    pub fn of_record(subagent: &Map<String, Value>) -> Self {
        Self {
            subagent_id: text(subagent, "id").unwrap_or_default().to_owned(),
            origin: text(subagent, "origin").map(str::to_owned),
            child_thread_id: text(subagent, "childThreadId").map(str::to_owned),
            provider_instance_id: text(subagent, "providerInstanceId").map(str::to_owned),
        }
    }
}

/// `endNativeSubagentTrees`: each native subagent interrupted with its child thread's runless
/// turns, and the subagents it started there, which a provider can record on that thread.
pub(crate) fn end_trees(
    transaction: &Transaction<'_>,
    dying: Vec<Dying>,
    child_thread_ids: &mut HashSet<String>,
    now: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<()> {
    let mut queue = dying;
    let mut next = 0;
    while next < queue.len() {
        let subagent = queue[next].clone();
        next += 1;
        let ended = end_orphaned(
            transaction,
            &subagent.subagent_id,
            "interrupted",
            now,
            events,
        )?;
        events.extend(ended);
        let Some(child) = subagent.child_thread_id.clone() else {
            continue;
        };
        if subagent.origin.as_deref() != Some("provider_native")
            || !child_thread_ids.insert(child.clone())
        {
            continue;
        }
        let exists: bool = transaction
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_threads \
                 WHERE thread_id = ?1)",
            )?
            .query_row([&child], |row| row.get(0))?;
        if !exists {
            continue;
        }
        let ended = end_runless_root_turns(
            transaction,
            &child,
            subagent.provider_instance_id.as_deref(),
            "interrupted",
            now,
            events,
        )?;
        events.extend(ended);
        for nested in rows(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id IS NULL AND type = 'subagent' \
               AND status IN ('pending', 'running', 'waiting') ORDER BY ordinal",
            [&child],
        )? {
            queue.push(Dying::of_item(&nested));
        }
        for nested in rows(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_subagents \
             WHERE thread_id = ?1 AND origin = 'provider_native' AND run_id IS NULL \
             ORDER BY COALESCE(started_at, ''), subagent_id",
            [&child],
        )? {
            queue.push(Dying::of_record(&nested));
        }
    }
    Ok(())
}
