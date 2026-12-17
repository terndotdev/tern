//! The record that proves which children a subagent call launched
//! (`resolveAntigravityInvokeRecord`): agy 1.5's detached children, a child the call already
//! named, or the `INVOKE_SUBAGENT` step in the parent's session database.

use std::cmp::Ordering;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};
use serde_json::{Map, Value};
use tern_server_acp_core::flavor::Sibling;
use tern_server_acp_core::model::js::{JS_DOT, js_trim};

use super::launches::{
    ANTIGRAVITY_SUBAGENT_BATCH_TITLE, BatchLaunch, ChildLaunch, antigravity_subagent_launches,
    describe_antigravity_subagent_launches,
};
use super::paths::{EntryKind, managed_path, read_dir_names, read_text};
use super::proto::{InvokeChild, InvokeRecord, decode_invoke_record, planner_invoke_call_ids};
use super::{AppDataDir, MAX_STEP_BYTES, brain_segments, is_native_id};
use crate::text::{TOOL_TEXT_LIMIT, bound_antigravity_tool_text, is_cut_antigravity_tool_text};

const INVOKE_SUBAGENT_STEP_TYPE: i64 = 127;
const MAX_INVOKE_ROWS: i64 = 200;
const MAX_SCAN_BYTES: i64 = 8 * 1024 * 1024;
const MAX_CHILDREN: usize = 16;
const MAX_MESSAGE_FILES: usize = 256;
const MAX_DETACHED_CHILDREN: usize = 64;

/// `/^(.+):(\d+)$/`: an auto-approved call's `<sessionId>:<plannerStep>` id.
#[expect(
    clippy::expect_used,
    reason = "the fixed step id regex interpolates only the fixed JS_DOT class"
)]
static STEP_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^({JS_DOT}+):([0-9]+)$")).expect("step id pattern"));

/// What a read asks about: the subagent call, the launch text tern stored for it, and the thread's
/// other Antigravity batches from this instance.
#[derive(Clone, Copy, Debug)]
pub(crate) struct InvokeQuery<'a> {
    pub root_session_id: &'a str,
    pub native_task_id: &'a str,
    pub child_session_id: Option<&'a str>,
    pub launch: &'a BatchLaunch,
    pub siblings: &'a [Sibling],
}

impl InvokeQuery<'_> {
    fn same_text(&self, title: Option<&str>, prompt: &str) -> bool {
        title == self.launch.title.as_deref() && prompt == self.launch.prompt
    }

    /// The planner step an auto-approved call names: `None` for a permission prompt's random id,
    /// `Some(-1)` for another session's step.
    fn planner_idx_of(&self, native_task_id: &str) -> Option<f64> {
        let captures = STEP_ID.captures(native_task_id)?;
        Some(if &captures[1] == self.root_session_id {
            // `Number(digits)`: a JavaScript number, bound as SQLite binds one.
            captures[2].parse::<f64>().unwrap_or(f64::INFINITY)
        } else {
            -1.0
        })
    }
}

/// A row's blob; `None` for text, a number or `NULL`.
fn blob(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<Vec<u8>>> {
    Ok(match row.get_ref(index)? {
        ValueRef::Blob(bytes) => Some(bytes.to_vec()),
        _ => None,
    })
}

/// `Number(value)` of an integer column; `NULL` is 0.
fn number(row: &Row<'_>, index: usize) -> rusqlite::Result<i64> {
    Ok(match row.get_ref(index)? {
        ValueRef::Integer(value) => value,
        ValueRef::Real(value) => value as i64,
        _ => 0,
    })
}

/// `plannerCallIdsAt`: the `invoke_subagent` call ids of a planner step; `None` when the step is
/// missing, oversized or undecodable.
fn planner_call_ids_at(
    database: &Connection,
    planner_idx: f64,
) -> rusqlite::Result<Option<Vec<String>>> {
    let planner = database
        .query_row(
            "SELECT step_payload FROM steps WHERE idx = ? AND step_format = 0 AND length(step_payload) <= ?",
            params![planner_idx, MAX_STEP_BYTES as i64],
            |row| blob(row, 0),
        )
        .optional()?
        .flatten();
    Ok(planner.as_deref().and_then(planner_invoke_call_ids))
}

/// `complete`: a record that names one child per launch, within the child limit.
fn complete(record: InvokeRecord) -> Option<InvokeRecord> {
    (record.launches.len() == record.children.len() && record.children.len() <= MAX_CHILDREN)
        .then_some(record)
}

/// `findInvokeRecord`. Auto-approved calls carry `<sessionId>:<plannerStep>`; the record with
/// that planner call's id is the proof. Permission prompts carry a random id, so the launch text
/// must match one record no auto-approved sibling claims, and no sibling may share the text.
pub(crate) fn find_invoke_record(
    database: &Connection,
    query: &InvokeQuery<'_>,
) -> rusqlite::Result<Option<InvokeRecord>> {
    if let Some(planner_idx) = query.planner_idx_of(query.native_task_id) {
        if planner_idx < 0.0 {
            return Ok(None);
        }
        let call_ids = planner_call_ids_at(database, planner_idx)?.unwrap_or_default();
        let [call_id] = call_ids.as_slice() else {
            return Ok(None);
        };
        // The record follows the planner step that issued the call. SQLite returns only
        // in-bound payloads, so an oversized row never reaches this process.
        let mut statement = database.prepare(
            "SELECT length(step_payload) AS size, CASE WHEN length(step_payload) <= ? THEN step_payload END AS step_payload FROM steps WHERE step_type = ? AND step_format = 0 AND idx > ? ORDER BY idx",
        )?;
        let mut rows = statement.query(params![
            MAX_STEP_BYTES as i64,
            INVOKE_SUBAGENT_STEP_TYPE,
            planner_idx
        ])?;
        let (mut count, mut bytes) = (0i64, 0i64);
        while let Some(row) = rows.next()? {
            let size = number(row, 0)?;
            count += 1;
            bytes += size;
            if count > MAX_INVOKE_ROWS || size > MAX_STEP_BYTES as i64 || bytes > MAX_SCAN_BYTES {
                return Ok(None);
            }
            let record = blob(row, 1)?.as_deref().and_then(decode_invoke_record);
            if let Some(record) = record
                && record.tool_call_id.as_deref() == Some(call_id.as_str())
            {
                return Ok(complete(record));
            }
        }
        return Ok(None);
    }

    let (rows, bytes, largest, other) = database.query_row(
        "SELECT count(*) AS rows, coalesce(sum(length(step_payload)), 0) AS bytes, coalesce(max(length(step_payload)), 0) AS largest, sum(step_format != 0) AS other FROM steps WHERE step_type = ?",
        params![INVOKE_SUBAGENT_STEP_TYPE],
        |row| Ok((number(row, 0)?, number(row, 1)?, number(row, 2)?, number(row, 3)?)),
    )?;
    if query
        .siblings
        .iter()
        .any(|sibling| query.same_text(sibling.title.as_deref(), &sibling.prompt))
        || rows > MAX_INVOKE_ROWS
        || bytes > MAX_SCAN_BYTES
        || largest > MAX_STEP_BYTES as i64
        || other > 0
    {
        return Ok(None);
    }
    let mut claimed = Vec::new();
    for sibling in query.siblings {
        let Some(idx) = query.planner_idx_of(&sibling.native_task_id) else {
            // A sibling whose launch text is missing, or cut under the same roles, cannot be
            // ruled out.
            let title = sibling.title.as_deref();
            if title == Some(ANTIGRAVITY_SUBAGENT_BATCH_TITLE)
                || title.is_some_and(is_cut_antigravity_tool_text)
                || (is_cut_antigravity_tool_text(&sibling.prompt)
                    && (title.is_none() || title == query.launch.title.as_deref()))
            {
                return Ok(None);
            }
            continue;
        };
        if idx < 0.0 {
            continue;
        }
        // Nor can one whose planner step is unreadable.
        match planner_call_ids_at(database, idx)? {
            Some(call_ids) if !call_ids.is_empty() => claimed.extend(call_ids),
            _ => return Ok(None),
        }
    }
    let mut matches = Vec::new();
    let mut statement =
        database.prepare("SELECT step_payload FROM steps WHERE step_type = ? ORDER BY idx")?;
    let mut rows = statement.query(params![INVOKE_SUBAGENT_STEP_TYPE])?;
    while let Some(row) = rows.next()? {
        // An unreadable record could be an identical launch, so uniqueness is unproven.
        let Some(record) = blob(row, 0)?.as_deref().and_then(decode_invoke_record) else {
            return Ok(None);
        };
        if record
            .tool_call_id
            .as_ref()
            .is_some_and(|id| claimed.contains(id))
        {
            continue;
        }
        // tern stored the launch from the bounded tool payload, so bound the record the same way.
        let bounded: Vec<ChildLaunch> = record
            .launches
            .iter()
            .map(|launch| ChildLaunch {
                role: bound_antigravity_tool_text(&launch.role, TOOL_TEXT_LIMIT),
                prompt: bound_antigravity_tool_text(&launch.prompt, TOOL_TEXT_LIMIT),
            })
            .collect();
        let described = describe_antigravity_subagent_launches(&bounded);
        if query.same_text(described.title.as_deref(), &described.prompt) {
            matches.push(record);
        }
    }
    Ok(match <[InvokeRecord; 1]>::try_from(matches) {
        Ok([record]) => complete(record),
        Err(_) => None,
    })
}

/// A message in a conversation's inbox (`decodeChildMessage`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChildMessage {
    pub sender: String,
    pub content: Option<String>,
    /// `sourceMetadata.conversationId`: the child a runtime notice names.
    pub source_conversation_id: Option<String>,
    /// `sourceMetadata.tool.conversationId`.
    pub tool_conversation_id: Option<String>,
    /// `sourceMetadata.tool.toolCall`.
    pub tool_call: Option<MessageToolCall>,
}

/// The tool call a message came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MessageToolCall {
    pub id: String,
    pub name: String,
    pub arguments_json: Option<String>,
}

/// An optional string field: `Ok(None)` when absent, an error when it is not a string.
pub(crate) fn optional_string(
    object: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, ()> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(()),
    }
}

/// An optional struct field: `Ok(None)` when absent, an error when it is not an object.
pub(crate) fn optional_object<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a Map<String, Value>>, ()> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::Object(inner)) => Ok(Some(inner)),
        Some(_) => Err(()),
    }
}

/// `JSON.parse` of a record, as an object.
pub(crate) fn parse_object(text: &str) -> Result<Map<String, Value>, ()> {
    match serde_json::from_str(text) {
        Ok(Value::Object(object)) => Ok(object),
        _ => Err(()),
    }
}

fn decode_child_message(text: &str) -> Result<ChildMessage, ()> {
    let object = parse_object(text)?;
    let sender = object.get("sender").and_then(Value::as_str).ok_or(())?;
    let content = optional_string(&object, "content")?;
    let metadata = optional_object(&object, "sourceMetadata")?;
    let source_conversation_id = metadata
        .map(|metadata| optional_string(metadata, "conversationId"))
        .transpose()?
        .flatten();
    let tool = metadata
        .map(|metadata| optional_object(metadata, "tool"))
        .transpose()?
        .flatten();
    let tool_conversation_id = tool
        .map(|tool| optional_string(tool, "conversationId"))
        .transpose()?
        .flatten();
    let tool_call = match tool
        .map(|tool| optional_object(tool, "toolCall"))
        .transpose()?
        .flatten()
    {
        None => None,
        Some(call) => Some(MessageToolCall {
            id: call.get("id").and_then(Value::as_str).ok_or(())?.to_owned(),
            name: call
                .get("name")
                .and_then(Value::as_str)
                .ok_or(())?
                .to_owned(),
            arguments_json: optional_string(call, "argumentsJson")?,
        }),
    };
    Ok(ChildMessage {
        sender: sender.to_owned(),
        content,
        source_conversation_id,
        tool_conversation_id,
        tool_call,
    })
}

/// `readInbox`: a conversation's inbox. An error past a bound or on a file it cannot read, so
/// nothing is proven.
pub(crate) fn read_inbox(
    profile_root: &Path,
    app_data: AppDataDir,
    conversation_id: &str,
) -> Result<Vec<ChildMessage>, ()> {
    let directory = brain_segments(app_data, conversation_id, &["messages"]);
    let Some(inbox) = managed_path(profile_root, &directory, EntryKind::Directory) else {
        return Ok(Vec::new());
    };
    // `read.json` is the runtime's read receipts, not a message.
    let names: Vec<String> = read_dir_names(&inbox.path)
        .map_err(|_| ())?
        .into_iter()
        .filter(|name| name.ends_with(".json") && name != "read.json")
        .collect();
    if names.len() > MAX_MESSAGE_FILES {
        return Err(());
    }
    names
        .iter()
        .map(|name| {
            let mut segments = directory.clone();
            segments.push(name);
            let file = managed_path(profile_root, &segments, EntryKind::File)
                .filter(|file| file.info.len() <= MAX_STEP_BYTES)
                .ok_or(())?;
            decode_child_message(&read_text(&file.path).map_err(|_| ())?)
        })
        .collect()
}

/// `listDetachedChildIds`: the children agy 1.5 recorded under the root's `subagents/`; `None`
/// when there is no such folder or more children than one read takes.
pub(crate) fn list_detached_child_ids(
    profile_root: &Path,
    app_data: AppDataDir,
    root_session_id: &str,
) -> Option<Vec<String>> {
    let segments = brain_segments(app_data, root_session_id, &["subagents"]);
    let children = managed_path(profile_root, &segments, EntryKind::Directory)?;
    let child_ids: Vec<String> = read_dir_names(&children.path)
        .ok()?
        .into_iter()
        .filter_map(|name| {
            name.strip_suffix(".json")
                .filter(|id| is_native_id(id))
                .map(str::to_owned)
        })
        .collect();
    (child_ids.len() <= MAX_DETACHED_CHILDREN).then_some(child_ids)
}

/// `detachedLaunchCall`: the root's `invoke_subagent` or `swarm` call a message came from.
pub(crate) fn detached_launch_call<'a>(
    message: &'a ChildMessage,
    root_session_id: &str,
) -> Option<&'a MessageToolCall> {
    let call = message.tool_call.as_ref()?;
    (message.sender == root_session_id
        && message
            .tool_conversation_id
            .as_deref()
            .is_none_or(|id| id == root_session_id)
        && (call.name == "invoke_subagent" || call.name == "swarm"))
        .then_some(call)
}

/// `swarmRoleLabel`: `@name` for a descriptor role `Swarm Worker (name)`.
fn swarm_role_label(descriptor_role: Option<&str>) -> Option<String> {
    let trimmed = js_trim(descriptor_role.unwrap_or_default());
    let name = trimmed.strip_prefix("Swarm Worker (")?.strip_suffix(')')?;
    // `.+` takes at least one character and no line terminator.
    (!name.is_empty() && !name.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
        .then(|| format!("@{}", js_trim(name)))
}

/// A detached child's record under the root's `subagents/` (`decodeDetachedSubagent`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DetachedSubagent {
    pub state: Option<String>,
    /// `subagentDescriptor.role`.
    pub role: Option<String>,
}

fn decode_detached_subagent(text: &str, child_id: &str) -> Result<Option<DetachedSubagent>, ()> {
    let object = parse_object(text)?;
    let conversation_id = optional_string(&object, "conversationId")?;
    let state = optional_string(&object, "state")?;
    let role = optional_object(&object, "subagentDescriptor")?
        .map(|descriptor| optional_string(descriptor, "role"))
        .transpose()?
        .flatten();
    Ok(conversation_id
        .is_none_or(|id| id == child_id)
        .then_some(DetachedSubagent { state, role }))
}

/// `readDetachedSubagent`: a detached child's record, when it names that child.
pub(crate) fn read_detached_subagent(
    profile_root: &Path,
    app_data: AppDataDir,
    root_session_id: &str,
    child_id: &str,
) -> Option<DetachedSubagent> {
    let name = format!("{child_id}.json");
    let segments = brain_segments(app_data, root_session_id, &["subagents", &name]);
    let file = managed_path(profile_root, &segments, EntryKind::File)
        .filter(|file| file.info.len() <= MAX_STEP_BYTES)?;
    decode_detached_subagent(&read_text(&file.path).ok()?, child_id)
        .ok()
        .flatten()
}

/// `localeCompare(other, undefined, {numeric: true})` for swarm worker labels: runs of digits
/// compare by value and the rest by its lower case, then as written. ICU's full collation is not
/// ported; worker labels are names with numbers.
fn numeric_compare(left: &str, right: &str) -> Ordering {
    fn chunks(text: &str) -> Vec<(bool, String)> {
        let mut chunks: Vec<(bool, String)> = Vec::new();
        for c in text.chars() {
            let digit = c.is_ascii_digit();
            match chunks.last_mut() {
                Some((last_digit, chunk)) if *last_digit == digit => chunk.push(c),
                _ => chunks.push((digit, c.to_string())),
            }
        }
        chunks
    }
    let (left_chunks, right_chunks) = (chunks(left), chunks(right));
    for (left_chunk, right_chunk) in left_chunks.iter().zip(&right_chunks) {
        let order = match (left_chunk, right_chunk) {
            ((true, left), (true, right)) => {
                let (left, right) = (left.trim_start_matches('0'), right.trim_start_matches('0'));
                left.len().cmp(&right.len()).then_with(|| left.cmp(right))
            }
            ((_, left), (_, right)) => left.to_lowercase().cmp(&right.to_lowercase()),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    left_chunks
        .len()
        .cmp(&right_chunks.len())
        .then_with(|| left.cmp(right))
}

/// `findDetachedInvokeRecord`: agy 1.5 records detached children under `subagents/` instead of
/// an `INVOKE_SUBAGENT` step; the child's own inbox carries the parent's launching call id.
pub(crate) fn find_detached_invoke_record(
    profile_root: &Path,
    app_data: AppDataDir,
    root_session_id: &str,
    native_task_id: &str,
) -> Option<InvokeRecord> {
    let child_ids = list_detached_child_ids(profile_root, app_data, root_session_id)?;
    let mut matches: Vec<(bool, InvokeRecord)> = Vec::new();
    for child_id in &child_ids {
        // An unreadable or oversized sibling inbox could also claim this id, so uniqueness is
        // unproven.
        let messages = read_inbox(profile_root, app_data, child_id).ok()?;
        let Some((launch_message, call)) = messages.iter().find_map(|message| {
            detached_launch_call(message, root_session_id)
                .filter(|call| call.id == native_task_id)
                .map(|call| (message, call))
        }) else {
            continue;
        };
        let subagent = read_detached_subagent(profile_root, app_data, root_session_id, child_id)?;
        let is_swarm = call.name == "swarm";
        let parsed_args = call
            .arguments_json
            .as_deref()
            .and_then(|json| serde_json::from_str::<Value>(json).ok());
        let arg_launches = antigravity_subagent_launches(parsed_args.as_ref());
        let descriptor_label = swarm_role_label(subagent.role.as_deref());
        let matched = match (&descriptor_label, &arg_launches) {
            (Some(label), _) if is_swarm => Some(
                arg_launches
                    .as_ref()
                    .and_then(|launches| {
                        launches
                            .iter()
                            .find(|launch| launch.role.starts_with(label.as_str()))
                    })
                    .cloned()
                    .unwrap_or_else(|| ChildLaunch {
                        role: label.clone(),
                        prompt: launch_message
                            .content
                            .clone()
                            .or_else(|| {
                                arg_launches
                                    .as_ref()
                                    .and_then(|launches| launches.first())
                                    .map(|launch| launch.prompt.clone())
                            })
                            .unwrap_or_default(),
                    }),
            ),
            (_, Some(launches)) => launches.first().cloned(),
            (_, None) => None,
        };
        let launch = matched.unwrap_or_else(|| ChildLaunch {
            role: descriptor_label
                .clone()
                .or_else(|| subagent.role.clone())
                .unwrap_or_default(),
            prompt: launch_message.content.clone().unwrap_or_default(),
        });
        matches.push((
            is_swarm,
            InvokeRecord {
                tool_call_id: Some(native_task_id.to_owned()),
                launches: vec![launch],
                children: vec![InvokeChild {
                    conversation_id: child_id.clone(),
                    log_uri: None,
                }],
            },
        ));
    }
    if matches.len() == 1 {
        return matches.pop().map(|(_, record)| record);
    }
    if matches.len() > 1 && matches.iter().all(|(is_swarm, _)| *is_swarm) {
        let mut ordered: Vec<InvokeRecord> =
            matches.into_iter().map(|(_, record)| record).collect();
        let role = |record: &InvokeRecord| {
            record
                .launches
                .first()
                .map(|launch| launch.role.clone())
                .unwrap_or_default()
        };
        ordered.sort_by(|left, right| numeric_compare(&role(left), &role(right)));
        return Some(InvokeRecord {
            tool_call_id: Some(native_task_id.to_owned()),
            launches: ordered
                .iter()
                .flat_map(|record| record.launches.clone())
                .collect(),
            children: ordered
                .into_iter()
                .flat_map(|record| record.children)
                .collect(),
        });
    }
    None
}

/// `resolveAntigravityInvokeRecord`: the detached record, else the child the call already named,
/// else the `INVOKE_SUBAGENT` step in the root's own session database.
pub(crate) fn resolve_invoke_record(
    profile_root: &Path,
    app_data: AppDataDir,
    query: &InvokeQuery<'_>,
) -> rusqlite::Result<Option<InvokeRecord>> {
    if let Some(record) = find_detached_invoke_record(
        profile_root,
        app_data,
        query.root_session_id,
        query.native_task_id,
    ) {
        return Ok(Some(record));
    }
    if let Some(child_session_id) = query.child_session_id.filter(|id| is_native_id(id)) {
        return Ok(Some(InvokeRecord {
            tool_call_id: Some(query.native_task_id.to_owned()),
            launches: vec![ChildLaunch {
                role: query.launch.title.clone().unwrap_or_default(),
                prompt: query.launch.prompt.clone(),
            }],
            children: vec![InvokeChild {
                conversation_id: child_session_id.to_owned(),
                log_uri: None,
            }],
        }));
    }
    let database_name = format!("{}.db", query.root_session_id);
    let segments = [app_data.name(), "conversations", database_name.as_str()];
    let Some(database) = managed_path(profile_root, &segments, EntryKind::File) else {
        return Ok(None);
    };
    let database = Connection::open_with_flags(&database.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    find_invoke_record(&database, query)
}
