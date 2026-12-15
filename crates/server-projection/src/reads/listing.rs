//! The thread listings `tern_thread_list` and `tern_thread_organize` read (`docs/server-orchestration.md`,
//! "Agent tools in own mode"), ported from `ProjectionStore.ts`: `listActiveThreads`, what
//! listings filter and order an active thread by, and `listActiveShellIndex`, what a shell's
//! trims read of every active thread. Both answer without building a shell; times stay as
//! stored, which the bridge reads back as upstream's `DateTime.makeUnsafe` does.

use rusqlite::Transaction;
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};

/// `CASE WHEN json_valid(...)`, as `indexedField` reads a payload field.
fn indexed(path: &str) -> String {
    format!("CASE WHEN json_valid(t.payload_json) THEN json_extract(t.payload_json, '{path}') END")
}

fn text(row: &rusqlite::Row<'_>, column: &str) -> rusqlite::Result<Option<String>> {
    row.get(column)
}

/// `shellIndexLineage`.
fn lineage(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let relationship = text(row, "relationship_to_parent")?;
    let mut lineage = Map::new();
    lineage.insert(
        "parentThreadId".to_owned(),
        json!(text(row, "parent_thread_id")?),
    );
    lineage.insert(
        "relationshipToParent".to_owned(),
        match relationship.as_deref() {
            Some(kind @ ("fork" | "subagent")) => json!(kind),
            _ => Value::Null,
        },
    );
    lineage.insert(
        "rootThreadId".to_owned(),
        json!(text(row, "root_thread_id")?),
    );
    if let Some(side_chat) = row.get::<_, Option<i64>>("side_chat")? {
        lineage.insert("sideChat".to_owned(), json!(side_chat == 1));
    }
    Ok(Value::Object(lineage))
}

/// The fields both listings share past the lineage.
fn shared(row: &rusqlite::Row<'_>, entry: &mut Map<String, Value>) -> rusqlite::Result<()> {
    if let (Some(environment_id), Some(thread_id)) = (
        text(row, "delegated_from_environment_id")?,
        text(row, "delegated_from_thread_id")?,
    ) {
        entry.insert(
            "delegatedFrom".to_owned(),
            json!({
                "environmentId": environment_id,
                "threadId": thread_id,
                "title": text(row, "delegated_from_title")?.unwrap_or_default(),
            }),
        );
    }
    let settled = text(row, "settled_override")?;
    entry.insert(
        "settledOverride".to_owned(),
        match settled.as_deref() {
            Some(kind @ ("settled" | "active")) => json!(kind),
            _ => Value::Null,
        },
    );
    entry.insert("settledAt".to_owned(), json!(text(row, "settled_at")?));
    Ok(())
}

/// `listActiveThreads`: every thread neither deleted nor archived, or one project's, unordered.
pub fn active_threads(
    transaction: &Transaction<'_>,
    project_id: Option<&str>,
) -> rusqlite::Result<Value> {
    let mut sql = "SELECT t.thread_id, t.project_id, t.title, t.updated_at, \
          json_extract(t.payload_json, '$.lineage.relationshipToParent') AS relationship_to_parent, \
          json_extract(t.payload_json, '$.lineage.parentThreadId') AS parent_thread_id, \
          json_extract(t.payload_json, '$.lineage.rootThreadId') AS root_thread_id, \
          json_extract(t.payload_json, '$.lineage.sideChat') AS side_chat, \
          json_extract(t.payload_json, '$.lineage.workflowStep') AS workflow_step, \
          json_extract(t.payload_json, '$.delegatedFrom.environmentId') AS delegated_from_environment_id, \
          json_extract(t.payload_json, '$.delegatedFrom.threadId') AS delegated_from_thread_id, \
          json_extract(t.payload_json, '$.delegatedFrom.title') AS delegated_from_title, \
          json_extract(t.payload_json, '$.settledOverride') AS settled_override, \
          json_extract(t.payload_json, '$.settledAt') AS settled_at, \
          json_extract(t.payload_json, '$.snoozedUntil') AS snoozed_until \
        FROM orchestration_v2_projection_threads t \
        WHERE t.deleted_at IS NULL AND t.archived_at IS NULL"
        .to_owned();
    let mut values = Vec::new();
    if let Some(project_id) = project_id {
        sql.push_str(" AND t.project_id = ?");
        values.push(Sql::Text(project_id.to_owned()));
    }
    let mut statement = transaction.prepare(&sql)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(values), |row| {
            let mut entry = Map::new();
            entry.insert("id".to_owned(), json!(text(row, "thread_id")?));
            entry.insert("projectId".to_owned(), json!(text(row, "project_id")?));
            entry.insert("title".to_owned(), json!(text(row, "title")?));
            let mut lineage = lineage(row)?;
            if row.get::<_, Option<i64>>("workflow_step")? == Some(1) {
                lineage["workflowStep"] = json!(true);
            }
            entry.insert("lineage".to_owned(), lineage);
            shared(row, &mut entry)?;
            entry.insert(
                "snoozedUntil".to_owned(),
                json!(text(row, "snoozed_until")?),
            );
            entry.insert("updatedAt".to_owned(), json!(text(row, "updated_at")?));
            Ok(Value::Object(entry))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Value::Array(rows))
}

/// `listActiveShellIndex`: every active thread in shell order, with whether anything can make
/// its shell live and whether it delegated a task to a linked environment.
pub fn active_shell_index(transaction: &Transaction<'_>) -> rusqlite::Result<Value> {
    let sql = format!(
        "SELECT t.thread_id, t.project_id, \
           {relationship} AS relationship_to_parent, \
           {parent} AS parent_thread_id, \
           {root} AS root_thread_id, \
           {side_chat} AS side_chat, \
           {delegated_environment} AS delegated_from_environment_id, \
           {delegated_thread} AS delegated_from_thread_id, \
           {delegated_title} AS delegated_from_title, \
           {settled_override} AS settled_override, \
           {settled_at} AS settled_at, \
           {pinned_at} AS pinned_at, \
           {pin_order_key} AS pin_order_key, \
           {snoozed_until} AS snoozed_until, \
           ( \
             t.thread_id IN ( \
               SELECT r.thread_id FROM orchestration_v2_projection_runs r \
               WHERE r.status IN ('queued', 'preparing', 'starting', 'running', 'waiting') \
             ) \
             OR t.thread_id IN ( \
               SELECT request.thread_id FROM orchestration_v2_projection_runtime_requests request \
               WHERE request.status = 'pending' \
             ) \
             OR t.thread_id IN ( \
               SELECT item.thread_id FROM orchestration_v2_projection_turn_items item \
               WHERE item.type IN ('command_execution', 'dynamic_tool', 'subagent') \
                 AND item.status NOT IN ('completed', 'interrupted', 'failed', 'cancelled') \
             ) \
             OR t.thread_id IN ( \
               SELECT link_request.thread_id FROM orchestration_v2_projection_turn_items link_request \
               WHERE link_request.type = 'link_request' AND link_request.status = 'waiting' \
             ) \
             OR t.thread_id IN ( \
               SELECT provider_thread.thread_id \
               FROM orchestration_v2_projection_provider_threads provider_thread \
               WHERE CASE WHEN json_valid(provider_thread.payload_json) \
                 THEN json_array_length(provider_thread.payload_json, '$.pendingBackgroundTasks') > 0 \
                 ELSE 0 END \
             ) \
             OR CASE WHEN {first_link} IS NOT NULL \
               THEN EXISTS ( \
                 SELECT 1 FROM json_each(t.payload_json, '$.pullRequests') link \
                 WHERE json_type(link.value, '$.watch') IS NOT NULL \
               ) \
               ELSE 0 END \
           ) AS may_be_live, \
           t.thread_id IN ( \
             SELECT subagent.thread_id FROM orchestration_v2_projection_subagents subagent \
             WHERE subagent.origin = 'app_owned' \
               AND subagent.child_thread_id IS NULL \
               AND json_type(subagent.payload_json, '$.remoteChild') = 'object' \
           ) AS has_remote_tasks \
         FROM orchestration_v2_projection_threads t \
         WHERE t.deleted_at IS NULL AND t.archived_at IS NULL \
         ORDER BY t.updated_at ASC, t.thread_id ASC",
        relationship = indexed("$.lineage.relationshipToParent"),
        parent = indexed("$.lineage.parentThreadId"),
        root = indexed("$.lineage.rootThreadId"),
        side_chat = indexed("$.lineage.sideChat"),
        delegated_environment = indexed("$.delegatedFrom.environmentId"),
        delegated_thread = indexed("$.delegatedFrom.threadId"),
        delegated_title = indexed("$.delegatedFrom.title"),
        settled_override = indexed("$.settledOverride"),
        settled_at = indexed("$.settledAt"),
        pinned_at = indexed("$.pinnedAt"),
        pin_order_key = indexed("$.pinOrderKey"),
        snoozed_until = indexed("$.snoozedUntil"),
        first_link = "CASE WHEN json_valid(t.payload_json) THEN json_type(t.payload_json, '$.pullRequests[0]') END",
    );
    let mut statement = transaction.prepare(&sql)?;
    let rows = statement
        .query_map([], |row| {
            let mut entry = Map::new();
            entry.insert("id".to_owned(), json!(text(row, "thread_id")?));
            entry.insert("projectId".to_owned(), json!(text(row, "project_id")?));
            entry.insert("lineage".to_owned(), lineage(row)?);
            shared(row, &mut entry)?;
            entry.insert("pinnedAt".to_owned(), json!(text(row, "pinned_at")?));
            entry.insert("pinOrderKey".to_owned(), json!(text(row, "pin_order_key")?));
            entry.insert(
                "snoozedUntil".to_owned(),
                json!(text(row, "snoozed_until")?),
            );
            entry.insert(
                "mayBeLive".to_owned(),
                json!(row.get::<_, i64>("may_be_live")? == 1),
            );
            entry.insert(
                "hasRemoteTasks".to_owned(),
                json!(row.get::<_, i64>("has_remote_tasks")? == 1),
            );
            Ok(Value::Object(entry))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Value::Array(rows))
}
