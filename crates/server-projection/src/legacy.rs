//! The V1 transcript import in own mode (`docs/server-orchestration.md`, "The V1 transcript
//! import"), ported from `LegacyV1ThreadImporter.ensureTranscript` and
//! `importPendingTranscripts` (`orchestration-v2/legacy/LegacyV1ThreadImporter.ts`) with the
//! parts of `EventSink.write` and `ProjectionStore.apply` its two event types need.
//!
//! Upstream imports a V1 thread's shell and its latest messages when it starts, and the rest of
//! its messages when the thread is first read or changed, or in the background after it starts.
//! Own mode does the second half the same way: each missing message becomes a `message.updated`
//! and a `turn-item.updated` event with their rows, 50 messages per transaction, and the
//! thread's import row is marked done once none is missing.
//!
//! Each step reads what is still missing in its own transaction, so imports of one thread from
//! several places never write a message twice. A message own mode cannot write exactly as
//! upstream would (an attachment with a capture source, a composer context record of a kind own
//! mode does not decode, a time not written as `toISOString` writes it, an assistant quote)
//! refuses the import and writes nothing for it.

use std::sync::{Arc, LazyLock};

use jiff::Timestamp;
use regex::Regex;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use crate::thread::iso;
use tern_server_store::db::Database;
use tern_server_wire::schema::{js_trim, utf16_len};

/// `IMPORT_EVENT_PREFIX`.
const PREFIX: &str = "migration:v1";
/// `TRANSCRIPT_EVENT_BATCH_SIZE / 2` messages, two events each.
const BATCH: usize = 50;

/// Why a transcript was not imported.
#[derive(Debug)]
pub enum ImportError {
    /// A message own mode does not write exactly yet, such as "a message with a composer
    /// context record of kind `element`".
    NotApplied(String),
    Sqlite(rusqlite::Error),
}

impl From<rusqlite::Error> for ImportError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotApplied(what) => {
                write!(
                    f,
                    "tern-server does not import a V1 transcript holding {what} yet."
                )
            }
            Self::Sqlite(error) => error.fmt(f),
        }
    }
}

impl ImportError {
    /// What own mode does not apply, for a command's refusal.
    pub fn not_applied(what: &str) -> String {
        format!("the V1 transcript import of a thread holding {what}")
    }

    /// `LegacyV1ThreadImportError` as upstream's RPC encodes the cause it carries.
    pub fn cause(&self, thread_id: &str) -> Value {
        json!({
            "name": "LegacyV1ThreadImportError",
            "message": format!("Failed to hydrate transcript for legacy v1 thread {thread_id}."),
            "cause": self.to_string(),
        })
    }
}

pub struct Legacy {
    db: Arc<Database>,
}

impl Legacy {
    pub fn new(db: Arc<Database>) -> Arc<Self> {
        Arc::new(Self { db })
    }

    /// `ensureTranscript`: imports the thread's V1 messages when its import is pending, one batch
    /// per transaction. It blocks.
    pub fn ensure(&self, thread_id: &str) -> Result<(), ImportError> {
        // A cheap look first: almost every thread has nothing to import.
        if !self
            .db
            .snapshot(|transaction| pending(transaction, thread_id))?
        {
            return Ok(());
        }
        // Propagate failures through write so it rolls back even if the last update fails.
        while let Step::More = self
            .db
            .write(|transaction| step(transaction, thread_id, BATCH))?
        {}
        Ok(())
    }

    /// `importPendingTranscripts`, which upstream runs in the background once it starts: every
    /// pending import in the order upstream takes them, a failed one left for the thread's next
    /// read. It blocks.
    pub fn import_pending(&self) {
        let threads: rusqlite::Result<Vec<String>> = self.db.snapshot(|transaction| {
            transaction
                .prepare(
                    "SELECT thread_id FROM orchestration_v2_legacy_imports \
                     WHERE transcript_imported_at IS NULL \
                     ORDER BY shell_imported_at ASC, thread_id ASC",
                )?
                .query_map([], |row| row.get(0))?
                .collect()
        });
        let threads = match threads {
            Ok(threads) => threads,
            Err(error) => {
                tracing::warn!(%error, "could not list pending V1 transcripts");
                return;
            }
        };
        for thread_id in threads {
            if let Err(error) = self.ensure(&thread_id) {
                // Upstream records `last_error` when its own write fails; a refusal here is not a
                // failure upstream would have, so nothing is written for it.
                tracing::warn!(%error, thread = thread_id, "a V1 transcript was not imported");
            }
        }
    }
}

/// `ensureTranscript` inside the caller's transaction, as a project delete imports each thread
/// before it deletes it.
pub fn import_in(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Result<(), ImportError>> {
    loop {
        match step(transaction, thread_id, usize::MAX) {
            Ok(Step::Done) => return Ok(Ok(())),
            Ok(Step::More) => {}
            Err(ImportError::Sqlite(error)) => return Err(error),
            Err(refused) => return Ok(Err(refused)),
        }
    }
}

/// Whether the thread's V1 transcript is still to be imported.
pub fn pending(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT transcript_imported_at IS NULL FROM orchestration_v2_legacy_imports \
             WHERE thread_id = ?1 LIMIT 1",
        )?
        .query_row([thread_id], |row| row.get::<_, bool>(0))
        .optional()
        .map(|pending| pending == Some(true))
}

enum Step {
    Done,
    More,
}

/// `LegacyMessageRow`.
struct Row {
    message_id: String,
    role: String,
    text: String,
    attachments_json: Option<String>,
    context_json: Option<String>,
    is_streaming: i64,
    created_at: String,
    updated_at: String,
    ordinal: i64,
}

/// One import step: the next `limit` missing messages, or the import marked done when none is.
fn step(transaction: &Transaction<'_>, thread_id: &str, limit: usize) -> Result<Step, ImportError> {
    if !pending(transaction, thread_id)? {
        return Ok(Step::Done);
    }
    let messages = list_messages(transaction, thread_id)?;
    let existing = existing_message_events(transaction, thread_id)?;
    let missing: Vec<&Row> = messages
        .iter()
        .filter(|row| !existing.contains(&format!("{PREFIX}:message:{}", row.message_id)))
        .collect();
    // Every missing message is built before any is written, so a refusal writes nothing.
    let built = missing
        .iter()
        .map(|row| build(thread_id, row))
        .collect::<Result<Vec<_>, _>>()?;
    let rest = built.len().saturating_sub(limit);
    if !built.is_empty() {
        let mut last = 0;
        for message in built.into_iter().take(limit) {
            last = write(transaction, thread_id, message)?;
        }
        record_projected_sequence(transaction, last)?;
    }
    if rest > 0 {
        return Ok(Step::More);
    }
    // The last batch marks the import done in its own transaction, which upstream commits
    // right after it.
    transaction
        .prepare_cached(
            "UPDATE orchestration_v2_legacy_imports SET transcript_imported_at = ?2, \
             imported_message_count = ?3, last_error = NULL WHERE thread_id = ?1",
        )?
        .execute(params![
            thread_id,
            iso(Timestamp::now().as_millisecond()),
            messages.len() as i64
        ])?;
    Ok(Step::Done)
}

/// `listMessages`.
fn list_messages(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Vec<Row>> {
    transaction
        .prepare_cached(
            "SELECT message_id, thread_id, role, text, attachments_json, context_json, \
             is_streaming, created_at, updated_at, \
             ROW_NUMBER() OVER (PARTITION BY thread_id ORDER BY created_at ASC, message_id ASC) \
               AS ordinal \
             FROM projection_thread_messages \
             WHERE thread_id = ?1 AND role IN ('user', 'assistant') \
             ORDER BY created_at ASC, message_id ASC",
        )?
        .query_map([thread_id], |row| {
            Ok(Row {
                message_id: row.get(0)?,
                role: row.get(2)?,
                text: row.get(3)?,
                attachments_json: row.get(4)?,
                context_json: row.get(5)?,
                is_streaming: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
                ordinal: row.get(9)?,
            })
        })?
        .collect()
}

fn existing_message_events(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<std::collections::HashSet<String>> {
    transaction
        .prepare_cached(
            "SELECT event_id FROM orchestration_events \
             INDEXED BY idx_orchestration_events_agent_stream_sequence \
             WHERE application_event_version = 2 AND aggregate_kind = 'thread' \
               AND stream_id = ?1 AND event_id LIKE ?2",
        )?
        .query_map(params![thread_id, format!("{PREFIX}:message:%")], |row| {
            row.get(0)
        })?
        .collect()
}

/// A message's two events, as `messageEvents` builds them and their schemas encode them.
struct Built {
    message_id: String,
    turn_item_id: String,
    ordinal: i64,
    role: String,
    created_at: String,
    updated_at: String,
    text: String,
    message: Map<String, Value>,
    turn_item: Map<String, Value>,
}

fn build(thread_id: &str, row: &Row) -> Result<Built, ImportError> {
    let not_applied = |what: &str| ImportError::NotApplied(what.to_owned());
    // `MessageId` and `ThreadId` encode trimmed, while the rows keep the id as it is.
    let trimmed = |id: &str| !id.is_empty() && js_trim(id) == id;
    if !trimmed(&row.message_id) || !trimmed(thread_id) {
        return Err(not_applied("a message whose id is not trimmed"));
    }
    let created_at = time(&row.created_at)
        .ok_or_else(|| not_applied("a message whose time is not an ISO time"))?;
    let updated_at = time(&row.updated_at)
        .ok_or_else(|| not_applied("a message whose time is not an ISO time"))?;
    let attachments = attachments(row.attachments_json.as_deref())?;
    let context = context(row.context_json.as_deref())?;
    if row.text.contains(CITATION_LINK_START) {
        return Err(not_applied("a message that quotes an assistant"));
    }
    let user = row.role == "user";
    let mut message = Map::new();
    message.insert(
        "createdBy".into(),
        json!(if user { "user" } else { "agent" }),
    );
    message.insert("creationSource".into(), json!("server"));
    message.insert("id".into(), json!(row.message_id));
    message.insert("threadId".into(), json!(thread_id));
    message.insert("runId".into(), Value::Null);
    message.insert("nodeId".into(), Value::Null);
    message.insert("role".into(), json!(row.role));
    message.insert("text".into(), json!(row.text));
    if let Some(context) = &context {
        message.insert("context".into(), context.clone());
    }
    message.insert("attachments".into(), Value::Array(attachments.clone()));
    message.insert("streaming".into(), json!(false));
    message.insert("createdAt".into(), json!(created_at));
    message.insert("updatedAt".into(), json!(updated_at));

    let turn_item_id = format!("{PREFIX}:turn-item:{}", row.message_id);
    let mut item = Map::new();
    item.insert("id".into(), json!(turn_item_id));
    item.insert("threadId".into(), json!(thread_id));
    for key in [
        "runId",
        "nodeId",
        "providerThreadId",
        "providerTurnId",
        "nativeItemRef",
        "parentItemId",
    ] {
        item.insert(key.into(), Value::Null);
    }
    item.insert("ordinal".into(), json!(row.ordinal));
    let status = if row.is_streaming == 1 {
        "interrupted"
    } else {
        "completed"
    };
    item.insert("status".into(), json!(status));
    item.insert("title".into(), Value::Null);
    item.insert("startedAt".into(), json!(created_at));
    item.insert("completedAt".into(), json!(updated_at));
    item.insert("updatedAt".into(), json!(updated_at));
    if user {
        item.insert("createdBy".into(), json!("user"));
        item.insert("creationSource".into(), json!("server"));
        item.insert("type".into(), json!("user_message"));
        item.insert("messageId".into(), json!(row.message_id));
        item.insert("inputIntent".into(), json!("turn_start"));
        item.insert("text".into(), json!(row.text));
        if let Some(context) = context {
            item.insert("context".into(), context);
        }
        item.insert("attachments".into(), Value::Array(attachments));
    } else {
        item.insert("type".into(), json!("assistant_message"));
        item.insert("messageId".into(), json!(row.message_id));
        item.insert("text".into(), json!(row.text));
        item.insert("streaming".into(), json!(false));
    }
    Ok(Built {
        message_id: row.message_id.clone(),
        turn_item_id,
        ordinal: row.ordinal,
        role: row.role.clone(),
        created_at,
        updated_at,
        text: row.text.clone(),
        message,
        turn_item: item,
    })
}

/// A V1 time as `toISOString` writes it. Upstream takes whatever `new Date` parses and falls
/// back to another time when it does not; own mode takes the ISO times upstream writes.
fn time(text: &str) -> Option<String> {
    static ISO: LazyLock<Regex> = LazyLock::new(|| {
        #[expect(
            clippy::expect_used,
            reason = "The ISO timestamp pattern is a fixed literal"
        )]
        Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,3})?Z$").expect("a valid regex")
    });
    if !ISO.is_match(text) {
        return None;
    }
    let time: Timestamp = text.parse().ok()?;
    Some(iso(time.as_millisecond()))
}

/// `attachmentsFor`: the attachments `Schema.Array(ChatAttachment)` decodes, or none when it
/// refuses them.
fn attachments(json: Option<&str>) -> Result<Vec<Value>, ImportError> {
    let not_applied = || ImportError::NotApplied("a message with these attachments".to_owned());
    let Some(json) = json else {
        return Ok(Vec::new());
    };
    let Ok(value) = serde_json::from_str::<Value>(json) else {
        return Err(not_applied());
    };
    let Value::Array(items) = value else {
        return Ok(Vec::new());
    };
    let mut decoded = Vec::with_capacity(items.len());
    for item in &items {
        match attachment(item) {
            Decoded::Value(value) => decoded.push(value),
            // One refused element refuses the array.
            Decoded::Refused => return Ok(Vec::new()),
            Decoded::Unported => return Err(not_applied()),
        }
    }
    Ok(decoded)
}

/// `contextFor`: the row's composer context, or none when it is not JSON or its schema refuses
/// it.
fn context(json: Option<&str>) -> Result<Option<Value>, ImportError> {
    let Some(json) = json.filter(|json| !json.is_empty()) else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<Value>(json) else {
        return Ok(None);
    };
    match crate::composer_context::decode(&value) {
        Ok(context) => Ok(Some(context)),
        Err(None) => Ok(None),
        Err(Some(what)) => Err(ImportError::NotApplied(format!("a message with {what}"))),
    }
}

pub enum Decoded {
    Value(Value),
    /// The schema refuses it.
    Refused,
    /// Own mode cannot tell what the schema makes of it.
    Unported,
}

/// `ChatAttachment`: an image, a file or an attachment of another type, tried in that order.
pub fn attachment(value: &Value) -> Decoded {
    let Some(object) = value.as_object() else {
        return if value.is_array() {
            Decoded::Unported
        } else {
            Decoded::Refused
        };
    };
    if object.get("type").and_then(Value::as_str) == Some("image") {
        if object.contains_key("source") {
            // `SnapShotSource`, a capture's window and accessibility tree.
            return Decoded::Unported;
        }
        if let Some(image) = image(object) {
            return Decoded::Value(image);
        }
    }
    if object.get("type").and_then(Value::as_str) == Some("file")
        && let Some(file) = file(object)
    {
        return Decoded::Value(file);
    }
    match unknown(object) {
        Some(value) => Decoded::Value(value),
        None => Decoded::Refused,
    }
}

/// `TrimmedNonEmptyString` with `isMaxLength`.
fn trimmed_text(value: Option<&Value>, max: usize) -> Option<String> {
    let trimmed = js_trim(value?.as_str()?);
    (!trimmed.is_empty() && utf16_len(trimmed) <= max).then(|| trimmed.to_owned())
}

/// `ChatAttachmentId`.
fn attachment_id(value: Option<&Value>) -> Option<String> {
    let id = trimmed_text(value, 128)?;
    id.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        .then_some(id)
}

/// `Schema.Int` within bounds, as JavaScript reads a JSON number.
fn int(value: Option<&Value>, min: i64, max: i64) -> Option<i64> {
    let number = value?.as_number()?;
    let n = match number.as_i64() {
        Some(n) => n,
        None => {
            let float = number.as_f64()?;
            if float.fract() != 0.0 || float.abs() >= 9_007_199_254_740_992.0 {
                return None;
            }
            float as i64
        }
    };
    (n.unsigned_abs() < 1 << 53 && (min..=max).contains(&n)).then_some(n)
}

fn image(object: &Map<String, Value>) -> Option<Value> {
    let mime_type = trimmed_text(object.get("mimeType"), 100)?;
    let image_type = mime_type
        .get(..6)
        .is_some_and(|start| start.eq_ignore_ascii_case("image/"));
    image_type.then_some(())?;
    Some(json!({
        "type": "image",
        "id": attachment_id(object.get("id"))?,
        "name": trimmed_text(object.get("name"), 255)?,
        "mimeType": mime_type,
        "sizeBytes": int(object.get("sizeBytes"), 0, 10 * 1024 * 1024)?,
    }))
}

fn file(object: &Map<String, Value>) -> Option<Value> {
    let mut file = Map::new();
    file.insert("type".into(), json!("file"));
    file.insert("id".into(), json!(attachment_id(object.get("id"))?));
    file.insert("name".into(), json!(trimmed_text(object.get("name"), 255)?));
    file.insert(
        "mimeType".into(),
        json!(trimmed_text(object.get("mimeType"), 100)?),
    );
    file.insert(
        "sizeBytes".into(),
        json!(int(object.get("sizeBytes"), 1, 50 * 1024 * 1024)?),
    );
    if let Some(source) = object.get("source") {
        // `PastedTextAttachmentSource`, `Schema.TaggedStruct("pasted-text", {})`.
        let tag = source.as_object()?.get("_tag")?.as_str()?;
        (tag == "pasted-text").then_some(())?;
        file.insert("source".into(), json!({ "_tag": "pasted-text" }));
    }
    Some(Value::Object(file))
}

fn unknown(object: &Map<String, Value>) -> Option<Value> {
    let kind = trimmed_text(object.get("type"), 50)?;
    (kind != "image" && kind != "file").then_some(())?;
    Some(json!({
        "type": kind,
        "id": attachment_id(object.get("id"))?,
        "name": trimmed_text(object.get("name"), 255)?,
        "mimeType": trimmed_text(object.get("mimeType"), 100)?,
        "sizeBytes": int(object.get("sizeBytes"), 0, i64::MAX)?,
    }))
}

/// Where `CITATION_LINK` can match; own mode does not read assistant quotes yet.
const CITATION_LINK_START: &str = "[Assistant quote](t3-citation://v1/";

/// `readableSearchText` for a text without assistant quotes: a link's label as it reads, or
/// `None` when that is the text.
pub fn readable_search_text(text: &str) -> Option<String> {
    // `LINK_LABEL`, with JavaScript's `\s`.
    static LINK_LABEL: LazyLock<Regex> = LazyLock::new(|| {
        const WS: &str = r"\t\n\x0B\x0C\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}";
        #[expect(clippy::expect_used, reason = "The link label pattern interpolates only the fixed WS class")]
        Regex::new(&format!(
            r"(!?\[)((?:[^\[\]\n]|\[[^\[\]\n]*\])*)(\]\((?:\\[^{WS}]|[^(){WS}\\]|\([^(){WS}]*\))*\))"
        ))
        .expect("a valid regex")
    });
    let readable = LINK_LABEL.replace_all(text, |captures: &regex::Captures<'_>| {
        let label = &captures[2];
        let decoded = unescape_label(label);
        if decoded == label {
            captures[0].to_owned()
        } else {
            decoded
        }
    });
    (readable != text).then(|| readable.into_owned())
}

/// `label.replace(/\\([\\*_~&])|&#9(1|3);/g, …)`.
fn unescape_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut rest = label;
    while let Some(first) = rest.chars().next() {
        if first == '\\'
            && let Some(escaped) = rest[1..].chars().next()
            && matches!(escaped, '\\' | '*' | '_' | '~' | '&')
        {
            out.push(escaped);
            rest = &rest[1 + escaped.len_utf8()..];
        } else if rest.starts_with("&#91;") {
            out.push('[');
            rest = &rest[5..];
        } else if rest.starts_with("&#93;") {
            out.push(']');
            rest = &rest[5..];
        } else {
            out.push(first);
            rest = &rest[first.len_utf8()..];
        }
    }
    out
}

/// Writes one message's events and rows, as `EventSink.write` appends, normalizes and projects
/// them. Returns the last event's sequence.
fn write(
    transaction: &Transaction<'_>,
    thread_id: &str,
    mut built: Built,
) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_turn_item_positions (thread_id, turn_item_id, ordinal) \
             VALUES (?1, ?2, ?3) ON CONFLICT(thread_id, turn_item_id) DO NOTHING",
        )?
        .execute(params![thread_id, built.turn_item_id, built.ordinal])?;
    // `TurnItemPositionStore.normalize`: an item outside any run keeps the position it has.
    let ordinal: i64 = transaction
        .prepare_cached(
            "SELECT ordinal FROM orchestration_v2_turn_item_positions \
             WHERE thread_id = ?1 AND turn_item_id = ?2 LIMIT 1",
        )?
        .query_row(params![thread_id, built.turn_item_id], |row| row.get(0))?;
    built.turn_item.insert("ordinal".into(), json!(ordinal));
    let message_json = Value::Object(built.message).to_string();
    let item_json = Value::Object(built.turn_item).to_string();

    append(
        transaction,
        &format!("{PREFIX}:message:{}", built.message_id),
        thread_id,
        "message.updated",
        &built.updated_at,
        &message_json,
    )?;
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_projection_messages (message_id, thread_id, run_id, \
             node_id, role, streaming, created_at, updated_at, payload_json, search_text) \
             VALUES (?1, ?2, NULL, NULL, ?3, 0, ?4, ?5, ?6, ?7) \
             ON CONFLICT(message_id) DO UPDATE SET thread_id = excluded.thread_id, \
             run_id = excluded.run_id, node_id = excluded.node_id, role = excluded.role, \
             streaming = excluded.streaming, created_at = excluded.created_at, \
             updated_at = excluded.updated_at, payload_json = excluded.payload_json, \
             search_text = excluded.search_text",
        )?
        .execute(params![
            built.message_id,
            thread_id,
            built.role,
            built.created_at,
            built.updated_at,
            message_json,
            readable_search_text(&built.text),
        ])?;
    touch(transaction, thread_id, &built.updated_at)?;

    let sequence = append(
        transaction,
        &format!("{PREFIX}:turn-item:{}", built.message_id),
        thread_id,
        "turn-item.updated",
        &built.updated_at,
        &item_json,
    )?;
    let item_type = if built.role == "user" {
        "user_message"
    } else {
        "assistant_message"
    };
    let item: Value = serde_json::from_str(&item_json).unwrap_or_default();
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, run_id, \
             node_id, provider_thread_id, provider_turn_id, parent_item_id, ordinal, type, status, \
             updated_at, payload_json, inline_work_output) \
             VALUES (?1, ?2, NULL, NULL, NULL, NULL, NULL, ?3, ?4, ?5, ?6, ?7, 0) \
             ON CONFLICT(turn_item_id) DO UPDATE SET thread_id = excluded.thread_id, \
             run_id = excluded.run_id, node_id = excluded.node_id, \
             provider_thread_id = excluded.provider_thread_id, \
             provider_turn_id = excluded.provider_turn_id, \
             parent_item_id = excluded.parent_item_id, ordinal = excluded.ordinal, \
             type = excluded.type, status = excluded.status, updated_at = excluded.updated_at, \
             payload_json = excluded.payload_json, \
             inline_work_output = excluded.inline_work_output",
        )?
        .execute(params![
            built.turn_item_id,
            thread_id,
            ordinal,
            item_type,
            item["status"].as_str(),
            built.updated_at,
            item_json,
        ])?;
    touch(transaction, thread_id, &built.updated_at)?;
    Ok(sequence)
}

/// `appendAgentEvents` for an event the server writes with no command.
fn append(
    transaction: &Transaction<'_>,
    event_id: &str,
    thread_id: &str,
    kind: &str,
    occurred_at: &str,
    payload_json: &str,
) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, stream_version, \
             event_type, occurred_at, command_id, causation_event_id, correlation_id, actor_kind, \
             payload_json, metadata_json, application_event_version) \
             VALUES (?1, 'thread', ?2, COALESCE((SELECT MAX(stream_version) + 1 \
             FROM orchestration_events WHERE aggregate_kind = 'thread' AND stream_id = ?2), 0), \
             ?3, ?4, NULL, NULL, NULL, 'server', ?5, '{}', 2) RETURNING sequence",
        )?
        .query_row(
            params![event_id, thread_id, kind, occurred_at, payload_json],
            |row| row.get(0),
        )
}

/// `writeThreadTouches`: an event that is not a thread event moves the thread's `updatedAt`.
fn touch(transaction: &Transaction<'_>, thread_id: &str, updated_at: &str) -> rusqlite::Result<()> {
    transaction
        .prepare_cached(
            "UPDATE orchestration_v2_projection_threads SET updated_at = ?2, \
             payload_json = json_set(payload_json, '$.updatedAt', ?2) WHERE thread_id = ?1",
        )?
        .execute(params![thread_id, updated_at])?;
    Ok(())
}

/// `recordProjectedSequence`.
fn record_projected_sequence(transaction: &Transaction<'_>, sequence: i64) -> rusqlite::Result<()> {
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_projection_metadata \
             (projection_name, schema_version, last_sequence, updated_at) \
             VALUES ('thread-projections', ?1, ?2, ?3) \
             ON CONFLICT(projection_name) DO UPDATE SET \
             schema_version = excluded.schema_version, \
             last_sequence = excluded.last_sequence, updated_at = excluded.updated_at",
        )?
        .execute(params![
            crate::shell::SCHEMA_VERSION,
            sequence,
            iso(Timestamp::now().as_millisecond())
        ])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        db.write(|tx| {
            tx.execute_batch(
                "INSERT INTO orchestration_v2_legacy_imports (thread_id, source_updated_at, \
                 shell_imported_at, transcript_imported_at, imported_message_count, last_error) \
                 VALUES ('t', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', NULL, 0, NULL);
                 INSERT INTO projection_thread_messages (message_id, thread_id, role, text, \
                 is_streaming, created_at, updated_at) VALUES \
                 ('m1', 't', 'user', 'one', 0, '2026-01-01T01:00:00.000Z', '2026-01-01T01:00:00.000Z'), \
                 ('m2', 't', 'assistant', 'two', 0, '2026-01-01T01:00:01.000Z', '2026-01-01T01:00:01.000Z');",
            )
        })
        .unwrap();
        (dir, db)
    }

    fn events(db: &Database) -> i64 {
        db.read(|tx| {
            tx.query_row("SELECT COUNT(*) FROM orchestration_events", [], |row| {
                row.get(0)
            })
        })
        .unwrap()
    }

    #[test]
    fn failed_completion_rolls_back_the_entire_batch_and_can_be_retried() {
        let (_dir, db) = database();
        let db = Arc::new(db);
        let legacy = Legacy::new(db.clone());
        db.write(|tx| tx.execute_batch(
            "CREATE TRIGGER interrupt_import BEFORE UPDATE OF transcript_imported_at
             ON orchestration_v2_legacy_imports BEGIN SELECT RAISE(ABORT, 'completion failed'); END;"
        )).unwrap();
        let error = legacy.ensure("t").unwrap_err();
        assert!(matches!(error, ImportError::Sqlite(_)));
        assert_eq!(error.to_string(), "completion failed");
        assert_eq!(events(&db), 0);
        assert!(db.read(|tx| pending(tx, "t")).unwrap());
        for table in [
            "orchestration_v2_projection_messages",
            "orchestration_v2_projection_turn_items",
            "orchestration_v2_turn_item_positions",
        ] {
            let count: i64 = db
                .read(|tx| {
                    tx.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                        row.get(0)
                    })
                })
                .unwrap();
            assert_eq!(count, 0, "{table}");
        }
        db.write(|tx| tx.execute_batch("DROP TRIGGER interrupt_import"))
            .unwrap();
        legacy.ensure("t").unwrap();
        assert_eq!(events(&db), 4);
        assert!(!db.read(|tx| pending(tx, "t")).unwrap());
    }

    #[test]
    fn a_message_own_mode_cannot_write_exactly_refuses_the_import_and_writes_nothing() {
        let (_dir, db) = database();
        db.write(|tx| {
            tx.execute(
                "UPDATE projection_thread_messages SET context_json = '{\"version\":1,\"records\":[{\"version\":1,\"contextId\":\"e\",\"label\":\"e\",\"kind\":\"element\"}]}' \
                 WHERE message_id = 'm2'",
                [],
            )
        })
        .unwrap();
        let db = Arc::new(db);
        let legacy = Legacy::new(db.clone());
        assert!(matches!(
            legacy.ensure("t"),
            Err(ImportError::NotApplied(_))
        ));
        assert_eq!(events(&db), 0);
        assert!(db.read(|tx| pending(tx, "t")).unwrap());
    }

    #[test]
    fn an_import_writes_each_missing_message_once_and_marks_the_thread_done() {
        let (_dir, db) = database();
        let db = Arc::new(db);
        let legacy = Legacy::new(db.clone());
        legacy.ensure("t").unwrap();
        assert_eq!(events(&db), 4);
        assert!(!db.read(|tx| pending(tx, "t")).unwrap());
        // A second import, from any path, finds nothing to do.
        legacy.ensure("t").unwrap();
        db.write(|tx| import_in(tx, "t")).unwrap().unwrap();
        assert_eq!(events(&db), 4);
    }
}
