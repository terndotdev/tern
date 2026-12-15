//! What the agent tools read of a thread besides its shell (`docs/server-orchestration.md`,
//! "Agent tools in own mode"), ported from `ProjectionStore.ts`: `getThreadRecords` without a
//! window, with the filters the thread tools pass; `getRunCount`; and `getTimelinePage`, the
//! visible rows of a thread with its fork ancestry, paged by view.
//!
//! The SQL is upstream's, with the planner hints left out. Payloads stay as stored, so the
//! bridge decodes them with the schemas upstream's store decodes them with.

use std::collections::HashMap;
use std::sync::Arc;

use rusqlite::Transaction;
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};

use super::js;
use super::projection::{self, ReadError, Record};

/// The record fields `getThreadRecords` reads (`ProjectionRecordField`).
const FIELDS: &[&str] = &[
    "runs",
    "attempts",
    "nodes",
    "subagents",
    "providerSessions",
    "providerThreads",
    "providerTurns",
    "runtimeRequests",
    "messages",
    "plans",
    "turnItems",
    "checkpointScopes",
    "checkpoints",
    "contextHandoffs",
    "contextTransfers",
];

/// The filters own mode reads as upstream does. Any other one a caller sets is refused, so a
/// read never answers more than upstream's would.
const FILTERS: &[&str] = &[
    "runIds",
    "runStatuses",
    "includeLatestRun",
    "latestRunLimit",
    "attemptIds",
    "nodeIds",
    "subagentIds",
    "subagentRunIds",
    "subagentChildThreadIds",
    "providerThreadIds",
    "providerTurnIds",
    "providerTurnAttemptIds",
    "providerTurnThreadIds",
    "latestProviderTurnUsageOnly",
    "runtimeRequestStatuses",
    "messageIds",
    "messageRoles",
    "messageRunIds",
    "monitorNotificationsOnly",
    "turnItemRequestIds",
    "turnItemTypes",
    "turnItemStatuses",
    "turnItemRunId",
    "turnItemRunIds",
    "turnItemNodeIds",
    "checkpointIds",
    "contextTransferStatuses",
    // Off, these read as unset.
    "omitSettledLeafNodes",
    "omitSettledSubagentRecords",
];

/// A filter's id list, as given.
fn list<'a>(filter: &'a Map<String, Value>, key: &str) -> Option<&'a Vec<Value>> {
    filter.get(key).and_then(Value::as_array)
}

/// `matchesNothing`: an empty list filters everything out.
fn matches_nothing(filter: &Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter()
        .any(|key| list(filter, key).is_some_and(Vec::is_empty))
}

/// `encodeIdList`.
fn id_list(values: &[Value]) -> Sql {
    Sql::Text(Value::Array(values.to_vec()).to_string())
}

/// A statement and its positional values.
struct Query {
    sql: String,
    values: Vec<Sql>,
}

impl Query {
    fn new(sql: &str, thread_id: &str) -> Self {
        Self {
            sql: sql.to_owned(),
            values: vec![Sql::Text(thread_id.to_owned())],
        }
    }

    fn push(&mut self, sql: &str, values: impl IntoIterator<Item = Sql>) {
        self.sql.push_str(sql);
        self.values.extend(values);
    }

    /// `AND <column> IN (...)` when the filter names the list.
    fn within(&mut self, filter: &Map<String, Value>, key: &str, column: &str) {
        if let Some(ids) = list(filter, key) {
            self.push(
                &format!(" AND {column} IN (SELECT value FROM json_each(?))"),
                [id_list(ids)],
            );
        }
    }

    fn payloads(self, transaction: &Transaction<'_>) -> Result<Vec<Record>, ReadError> {
        let mut statement = transaction.prepare(&self.sql)?;
        let texts = statement
            .query_map(rusqlite::params_from_iter(self.values), |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        texts
            .iter()
            .map(|payload| js::parse_object(payload).ok_or(ReadError::Payload))
            .collect()
    }
}

fn thread_record(transaction: &Transaction<'_>, thread_id: &str) -> Result<Record, ReadError> {
    let payload: Option<String> = rusqlite::OptionalExtension::optional(transaction.query_row(
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1 LIMIT 1",
        [thread_id],
        |row| row.get(0),
    ))?;
    let payload = payload.ok_or(ReadError::NotFound)?;
    js::parse_object(&payload).ok_or(ReadError::Payload)
}

fn runs(
    transaction: &Transaction<'_>,
    thread_id: &str,
    filter: &Map<String, Value>,
) -> Result<Vec<Record>, ReadError> {
    let statuses = list(filter, "runStatuses");
    let include_latest = filter.get("includeLatestRun") == Some(&json!(true));
    let latest_limit = filter.get("latestRunLimit").and_then(Value::as_i64);
    if matches_nothing(filter, &["runIds"])
        || (matches_nothing(filter, &["runStatuses"]) && !include_latest && latest_limit.is_none())
    {
        return Ok(Vec::new());
    }
    let mut query = Query::new(
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?",
        thread_id,
    );
    query.within(filter, "runIds", "run_id");
    match (latest_limit, statuses) {
        (Some(limit), statuses) => {
            query.push(
                " AND run_id IN (SELECT run_id FROM (SELECT run_id FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ? ORDER BY ordinal DESC LIMIT ?)",
                [Sql::Text(thread_id.to_owned()), Sql::Integer(limit)],
            );
            if let Some(statuses) = statuses {
                query.push(
                    " UNION SELECT run_id FROM orchestration_v2_projection_runs WHERE thread_id = ? \
                     AND status IN (SELECT value FROM json_each(?))",
                    [Sql::Text(thread_id.to_owned()), id_list(statuses)],
                );
            }
            query.push(") ORDER BY ordinal ASC", []);
        }
        (None, None) => query.push(" ORDER BY ordinal ASC", []),
        (None, Some(statuses)) if !include_latest => query.push(
            " AND status IN (SELECT value FROM json_each(?)) ORDER BY ordinal ASC",
            [id_list(statuses)],
        ),
        (None, Some(statuses)) => query.push(
            " AND (status IN (SELECT value FROM json_each(?)) OR run_id = ( \
               SELECT run_id FROM orchestration_v2_projection_runs WHERE thread_id = ? \
                 AND (status <> 'cancelled' OR json_extract(payload_json, '$.startedAt') IS NOT NULL) \
               ORDER BY ordinal DESC LIMIT 1)) ORDER BY ordinal ASC",
            [id_list(statuses), Sql::Text(thread_id.to_owned())],
        ),
    }
    query.payloads(transaction)
}

fn turn_items(
    transaction: &Transaction<'_>,
    thread_id: &str,
    filter: &Map<String, Value>,
) -> Result<Vec<Record>, ReadError> {
    if matches_nothing(
        filter,
        &[
            "turnItemRequestIds",
            "turnItemTypes",
            "turnItemStatuses",
            "turnItemRunIds",
            "turnItemNodeIds",
        ],
    ) {
        return Ok(Vec::new());
    }
    let mut query = Query::new(
        "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE thread_id = ?",
        thread_id,
    );
    query.within(
        filter,
        "turnItemRequestIds",
        "json_extract(payload_json, '$.requestId')",
    );
    query.within(filter, "turnItemTypes", "type");
    query.within(filter, "turnItemStatuses", "status");
    if let Some(run_id) = filter.get("turnItemRunId").and_then(Value::as_str) {
        query.push(" AND run_id = ?", [Sql::Text(run_id.to_owned())]);
    }
    query.within(filter, "turnItemNodeIds", "node_id");
    if let Some(run_ids) = list(filter, "turnItemRunIds") {
        let ids: Vec<Value> = run_ids.iter().filter(|id| !id.is_null()).cloned().collect();
        let with_null = run_ids.iter().any(Value::is_null);
        match (with_null, ids.is_empty()) {
            (false, _) => query.push(
                " AND run_id IN (SELECT value FROM json_each(?))",
                [id_list(&ids)],
            ),
            (true, true) => query.push(" AND run_id IS NULL", []),
            (true, false) => query.push(
                " AND (run_id IN (SELECT value FROM json_each(?)) OR run_id IS NULL)",
                [id_list(&ids)],
            ),
        }
    }
    query.push(" ORDER BY ordinal ASC, turn_item_id ASC", []);
    query.payloads(transaction)
}

/// One field's rows, as `readCanonicalProjection` reads them without a window.
fn field(
    transaction: &Transaction<'_>,
    thread_id: &str,
    name: &str,
    filter: &Map<String, Value>,
) -> Result<Vec<Record>, ReadError> {
    let thread = || Sql::Text(thread_id.to_owned());
    let query = match name {
        "runs" => return runs(transaction, thread_id, filter),
        "turnItems" => return turn_items(transaction, thread_id, filter),
        "attempts" => {
            if matches_nothing(filter, &["attemptIds"]) {
                return Ok(Vec::new());
            }
            let mut query = Query::new(
                "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE thread_id = ?",
                thread_id,
            );
            query.within(filter, "attemptIds", "attempt_id");
            query.push(" ORDER BY run_id ASC, attempt_ordinal ASC", []);
            query
        }
        "nodes" => {
            if matches_nothing(filter, &["nodeIds"]) {
                return Ok(Vec::new());
            }
            let mut query = Query::new(
                "SELECT payload_json FROM orchestration_v2_projection_nodes AS node \
                 WHERE node.thread_id = ?",
                thread_id,
            );
            query.within(filter, "nodeIds", "node.node_id");
            query.push(
                " ORDER BY COALESCE(node.started_at, ''), node.node_id ASC",
                [],
            );
            query
        }
        "subagents" => {
            if matches_nothing(
                filter,
                &["subagentIds", "subagentRunIds", "subagentChildThreadIds"],
            ) {
                return Ok(Vec::new());
            }
            let mut query = Query::new(
                "SELECT payload_json FROM orchestration_v2_projection_subagents AS subagent \
                 WHERE thread_id = ?",
                thread_id,
            );
            query.within(filter, "subagentIds", "subagent_id");
            query.within(filter, "subagentChildThreadIds", "child_thread_id");
            query.within(filter, "subagentRunIds", "run_id");
            query.push(" ORDER BY COALESCE(started_at, ''), subagent_id ASC", []);
            query
        }
        "providerSessions" => Query::new(
            "SELECT sessions.payload_json \
             FROM orchestration_v2_projection_provider_sessions AS sessions \
             INNER JOIN orchestration_v2_projection_provider_session_bindings AS bindings \
               ON bindings.provider_session_id = sessions.provider_session_id \
             WHERE bindings.thread_id = ? \
             ORDER BY sessions.updated_at ASC, sessions.provider_session_id ASC",
            thread_id,
        ),
        "providerThreads" => {
            if matches_nothing(filter, &["providerThreadIds"]) {
                return Ok(Vec::new());
            }
            let mut query = Query::new(
                "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
                 WHERE (thread_id = ? \
                   OR owner_node_id IN ( \
                     SELECT owner.node_id \
                     FROM orchestration_v2_projection_provider_threads AS owned \
                     CROSS JOIN orchestration_v2_projection_nodes AS owner \
                       ON owner.node_id = owned.owner_node_id \
                     WHERE owned.owner_node_id IS NOT NULL AND owner.thread_id = ?) \
                   OR provider_thread_id IN ( \
                     SELECT provider_thread_id FROM orchestration_v2_projection_subagents \
                     WHERE thread_id = ? AND provider_thread_id IS NOT NULL))",
                thread_id,
            );
            query.values.extend([thread(), thread()]);
            query.within(filter, "providerThreadIds", "provider_thread_id");
            query.push(
                " ORDER BY COALESCE(first_run_ordinal, 0), provider_thread_id ASC",
                [],
            );
            query
        }
        "providerTurns" => {
            if matches_nothing(
                filter,
                &[
                    "providerTurnIds",
                    "providerTurnAttemptIds",
                    "providerTurnThreadIds",
                ],
            ) {
                return Ok(Vec::new());
            }
            let mut query = Query::new(
                "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
                 WHERE thread_id = ?",
                thread_id,
            );
            query.within(filter, "providerTurnIds", "provider_turn_id");
            query.within(filter, "providerTurnAttemptIds", "run_attempt_id");
            query.within(filter, "providerTurnThreadIds", "provider_thread_id");
            if filter.get("latestProviderTurnUsageOnly") == Some(&json!(true)) {
                query.push(
                    " AND json_extract(payload_json, '$.tokenUsage') IS NOT NULL \
                     ORDER BY julianday(json_extract(payload_json, '$.tokenUsage.updatedAt')) DESC, \
                       provider_thread_id ASC, ordinal ASC LIMIT 1",
                    [],
                );
            } else {
                query.push(" ORDER BY provider_thread_id ASC, ordinal ASC", []);
            }
            query
        }
        "runtimeRequests" => {
            if matches_nothing(filter, &["runtimeRequestStatuses"]) {
                return Ok(Vec::new());
            }
            let mut query = Query::new(
                "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
                 WHERE thread_id = ?",
                thread_id,
            );
            query.within(filter, "runtimeRequestStatuses", "status");
            query.push(" ORDER BY created_at ASC, runtime_request_id ASC", []);
            query
        }
        "messages" => {
            if matches_nothing(filter, &["messageIds", "messageRoles", "messageRunIds"]) {
                return Ok(Vec::new());
            }
            let mut query = Query::new(
                "SELECT payload_json FROM orchestration_v2_projection_messages WHERE thread_id = ?",
                thread_id,
            );
            query.within(filter, "messageIds", "message_id");
            query.within(filter, "messageRoles", "role");
            if filter.get("monitorNotificationsOnly") == Some(&json!(true)) {
                query.push(
                    " AND json_extract(payload_json, '$.notification.source.kind') = 'monitor'",
                    [],
                );
            }
            query.within(filter, "messageRunIds", "run_id");
            query.push(" ORDER BY created_at ASC, message_id ASC", []);
            query
        }
        "plans" => Query::new(
            "SELECT payload_json FROM orchestration_v2_projection_plans \
             WHERE thread_id = ? ORDER BY plan_id ASC",
            thread_id,
        ),
        "checkpointScopes" => Query::new(
            "SELECT payload_json FROM orchestration_v2_projection_checkpoint_scopes \
             WHERE thread_id = ? ORDER BY ordinal_within_parent ASC, scope_id ASC",
            thread_id,
        ),
        "checkpoints" => {
            if matches_nothing(filter, &["checkpointIds"]) {
                return Ok(Vec::new());
            }
            let mut query = Query::new(
                "SELECT payload_json FROM orchestration_v2_projection_checkpoints WHERE thread_id = ?",
                thread_id,
            );
            query.within(filter, "checkpointIds", "checkpoint_id");
            query.push(" ORDER BY scope_id ASC, ordinal_within_scope ASC", []);
            query
        }
        "contextHandoffs" => Query::new(
            "SELECT payload_json FROM orchestration_v2_projection_context_handoffs \
             WHERE thread_id = ? ORDER BY rowid ASC",
            thread_id,
        ),
        "contextTransfers" => {
            if matches_nothing(filter, &["contextTransferStatuses"]) {
                return Ok(Vec::new());
            }
            match list(filter, "contextTransferStatuses") {
                None => {
                    let mut query = Query::new(
                        "SELECT payload_json FROM orchestration_v2_projection_context_transfers \
                         WHERE (source_thread_id = ? OR target_thread_id = ?) ORDER BY rowid ASC",
                        thread_id,
                    );
                    query.values.push(thread());
                    query
                }
                Some(statuses) => {
                    let mut query = Query::new(
                        "SELECT payload_json FROM orchestration_v2_projection_context_transfers \
                         WHERE rowid IN ( \
                           SELECT rowid FROM orchestration_v2_projection_context_transfers \
                           WHERE source_thread_id = ? AND status IN (SELECT value FROM json_each(?)) \
                           UNION \
                           SELECT rowid FROM orchestration_v2_projection_context_transfers \
                           WHERE target_thread_id = ? AND status IN (SELECT value FROM json_each(?))) \
                         ORDER BY rowid ASC",
                        thread_id,
                    );
                    query
                        .values
                        .extend([id_list(statuses), thread(), id_list(statuses)]);
                    query
                }
            }
        }
        _ => return Err(ReadError::Unsupported("this record field")),
    };
    query.payloads(transaction)
}

/// The first ordinal of each message's items, as the read looks them up when the items it
/// loaded do not order its messages.
fn message_ordinals(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_ids: Option<Vec<Value>>,
) -> Result<HashMap<String, i64>, ReadError> {
    let mut query = Query::new(
        "SELECT json_extract(payload_json, '$.messageId') AS message_id, MIN(ordinal) AS ordinal \
         FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ? AND type IN ('user_message', 'assistant_message') \
           AND json_valid(payload_json)",
        thread_id,
    );
    if let Some(ids) = message_ids {
        query.push(
            " AND json_extract(payload_json, '$.messageId') IN (SELECT value FROM json_each(?))",
            [id_list(&ids)],
        );
    }
    query.push(" GROUP BY json_extract(payload_json, '$.messageId')", []);
    let mut statement = transaction.prepare(&query.sql)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(query.values), |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(message, ordinal)| Some((message?, ordinal)))
        .collect())
}

/// `getThreadRecords`: the thread and the fields asked for, read as `readCanonicalProjection`
/// reads them without a window. A deleted thread is read too; a missing one is
/// [`ReadError::NotFound`].
pub fn thread_records(
    transaction: &Transaction<'_>,
    thread_id: &str,
    fields: &[String],
    filter: &Map<String, Value>,
) -> Result<Map<String, Value>, ReadError> {
    if let Some(name) = fields.iter().find(|name| !FIELDS.contains(&name.as_str())) {
        tracing::debug!(field = %name, "a record field own mode does not read");
        return Err(ReadError::Unsupported("this record field"));
    }
    for (key, value) in filter {
        let off = value.is_null() || *value == json!(false);
        if !FILTERS.contains(&key.as_str()) && !off {
            tracing::debug!(filter = %key, "a record filter own mode does not read");
            return Err(ReadError::Unsupported("this record filter"));
        }
    }
    if ["omitSettledLeafNodes", "omitSettledSubagentRecords"]
        .iter()
        .any(|key| filter.get(*key) == Some(&json!(true)))
    {
        return Err(ReadError::Unsupported("this record filter"));
    }
    let thread = thread_record(transaction, thread_id)?;
    let has = |name: &str| fields.iter().any(|field| field == name);
    let mut read: HashMap<&str, Vec<Record>> = HashMap::new();
    for name in FIELDS {
        if has(name) {
            read.insert(name, field(transaction, thread_id, name, filter)?);
        }
    }
    if has("messages") {
        let messages = read.remove("messages").unwrap_or_default();
        let items: Vec<Arc<Record>> = read
            .get("turnItems")
            .map(|items| items.iter().cloned().map(Arc::new).collect())
            .unwrap_or_default();
        let user_only = messages
            .iter()
            .all(|message| message.get("role") == Some(&json!("user")));
        let narrowed = [
            "turnItemRequestIds",
            "turnItemStatuses",
            "turnItemRunId",
            "turnItemRunIds",
            "turnItemNodeIds",
        ]
        .iter()
        .any(|key| filter.get(*key).is_some_and(|value| !value.is_null()));
        let loads_every_item_of = |kind: &str| {
            has("turnItems")
                && !narrowed
                && list(filter, "turnItemTypes")
                    .is_none_or(|types| types.iter().any(|value| value == kind))
        };
        let ordinals = if messages.len() > 1
            && !(loads_every_item_of("user_message")
                && (user_only || loads_every_item_of("assistant_message")))
        {
            let roles = list(filter, "messageRoles");
            let broad = list(filter, "messageIds").is_none()
                && list(filter, "messageRunIds").is_none()
                && roles.is_none_or(|roles| {
                    roles.contains(&json!("user")) && roles.contains(&json!("assistant"))
                });
            let ids = (!broad).then(|| {
                messages
                    .iter()
                    .filter_map(|message| message.get("id").cloned())
                    .collect()
            });
            message_ordinals(transaction, thread_id, ids)?
        } else {
            HashMap::new()
        };
        read.insert(
            "messages",
            projection::sort_messages_with(messages, &items, ordinals),
        );
    }
    let mut records = Map::new();
    records.insert("thread".to_owned(), Value::Object(thread));
    for name in fields {
        let rows = read.remove(name.as_str()).unwrap_or_default();
        records.insert(
            name.clone(),
            Value::Array(rows.into_iter().map(Value::Object).collect()),
        );
    }
    Ok(records)
}

/// `getRunCount`.
pub fn run_count(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<i64> {
    transaction.query_row(
        "SELECT COUNT(*) FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
        [thread_id],
        |row| row.get(0),
    )
}

/// The types the `messages` view shows.
const MESSAGE_VIEW: &[&str] = &["user_message", "assistant_message", "proposed_plan"];

/// `getTimelinePage` for the options `tern_thread_read` passes: the thread's visible rows, its fork
/// source's history included, filtered by view or to one item, and paged by position. A
/// `beforePosition` of `null` stands for `Infinity`, which JSON cannot carry.
pub fn timeline_page(
    transaction: &Transaction<'_>,
    thread_id: &str,
    options: &Map<String, Value>,
) -> Result<Value, ReadError> {
    if options.get("attachmentId").is_some_and(|id| !id.is_null()) {
        return Err(ReadError::Unsupported("a timeline page by attachment"));
    }
    let limit = options
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or_default() as usize;
    let after = options
        .get("afterPosition")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    // `None` is no `beforePosition`; `Some(None)`, `Infinity`.
    let before: Option<Option<i64>> = options
        .get("beforePosition")
        .map(|position| position.as_i64());
    let item_id = options.get("itemId").and_then(Value::as_str);
    let activity = options.get("view").and_then(Value::as_str) == Some("activity");

    let whole = projection::whole(transaction, thread_id)?;
    let visible = whole.visible_turn_items;
    let total = visible.len();
    let in_view: Vec<(i64, &projection::Projected)> = visible
        .iter()
        .enumerate()
        .map(|(position, row)| (position as i64, row))
        .filter(|(_, row)| match item_id {
            Some(item_id) => row.source_item_id == item_id,
            None => {
                activity
                    || row
                        .item
                        .get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| MESSAGE_VIEW.contains(&kind))
            }
        })
        .collect();
    let below = |position: i64| match before {
        Some(Some(before)) => position < before,
        _ => true,
    };
    let matching: Vec<&(i64, &projection::Projected)> = match item_id {
        Some(_) => in_view.iter().collect(),
        None => in_view
            .iter()
            .filter(|(position, _)| *position > after && below(*position))
            .collect(),
    };
    let page: &[&(i64, &projection::Projected)] = match before {
        None => &matching[..limit.min(matching.len())],
        Some(_) => &matching[matching.len().saturating_sub(limit)..],
    };
    let page_start = page.first().map_or(after + 1, |(position, _)| *position);
    let has_more = match before {
        None => matching.len() > page.len(),
        Some(None) => false,
        Some(Some(before)) => in_view.last().map_or(-1, |(position, _)| *position) >= before,
    };
    let has_earlier = in_view
        .first()
        .is_some_and(|(position, _)| *position < page_start);
    let items: Vec<Value> = page
        .iter()
        .map(|(position, row)| {
            json!({
                "position": position,
                "sourceThreadId": row.source_thread_id,
                "sourceItemId": row.source_item_id,
                "visibility": row.visibility,
                "item": Value::Object((*row.item).clone()),
            })
        })
        .collect();
    Ok(json!({
        "items": items,
        "totalItems": total,
        "hasMore": has_more,
        "hasEarlier": has_earlier,
    }))
}
