//! The V1 transcript import's decisions (`LegacyV1ThreadImporter`,
//! `orchestration-v2/legacy/LegacyV1ThreadImporter.ts`), apart from the transaction it runs in:
//! which V1 messages are still missing, the two events each becomes (`build`), with the
//! attachments, composer context and times upstream's schemas decode, and the search text the
//! message row keeps. `tern-server-projection`'s `legacy` reads the rows, writes the events and
//! marks the import done.

use std::collections::HashSet;
use std::sync::LazyLock;

use jiff::Timestamp;
use regex::Regex;
use serde_json::{Map, Value, json};
use tern_server_wire::schema::{js_trim, utf16_len};
use tern_server_wire::time::iso;

/// `IMPORT_EVENT_PREFIX`.
pub const PREFIX: &str = "migration:v1";

/// A message own mode does not write exactly yet, such as "a message with a composer context
/// record of kind `element`".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotApplied(pub String);

/// `LegacyMessageRow`.
#[derive(Debug, Clone)]
pub struct Row {
    pub message_id: String,
    pub role: String,
    pub text: String,
    pub attachments_json: Option<String>,
    pub context_json: Option<String>,
    pub is_streaming: i64,
    pub created_at: String,
    pub updated_at: String,
    pub ordinal: i64,
}

/// The messages whose `message.updated` event is not among `existing`, in their order.
pub fn missing<'a>(messages: &'a [Row], existing: &HashSet<String>) -> Vec<&'a Row> {
    messages
        .iter()
        .filter(|row| !existing.contains(&format!("{PREFIX}:message:{}", row.message_id)))
        .collect()
}

/// A message's two events, as `messageEvents` builds them and their schemas encode them.
#[derive(Debug, Clone)]
pub struct Built {
    pub message_id: String,
    pub turn_item_id: String,
    pub ordinal: i64,
    pub role: String,
    pub created_at: String,
    pub updated_at: String,
    pub text: String,
    pub message: Map<String, Value>,
    pub turn_item: Map<String, Value>,
}

impl Built {
    /// The turn item's `type`.
    pub fn item_type(&self) -> &'static str {
        if self.role == "user" {
            "user_message"
        } else {
            "assistant_message"
        }
    }
}

/// A message's two events, or what own mode does not apply of it.
pub fn build(thread_id: &str, row: &Row) -> Result<Built, NotApplied> {
    let not_applied = |what: &str| NotApplied(what.to_owned());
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
pub fn time(text: &str) -> Option<String> {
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
pub fn attachments(json: Option<&str>) -> Result<Vec<Value>, NotApplied> {
    let not_applied = || NotApplied("a message with these attachments".to_owned());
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
pub fn context(json: Option<&str>) -> Result<Option<Value>, NotApplied> {
    let Some(json) = json.filter(|json| !json.is_empty()) else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<Value>(json) else {
        return Ok(None);
    };
    match crate::composer_context::decode(&value) {
        Ok(context) => Ok(Some(context)),
        Err(None) => Ok(None),
        Err(Some(what)) => Err(NotApplied(format!("a message with {what}"))),
    }
}

#[derive(Debug, Clone, PartialEq)]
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
pub const CITATION_LINK_START: &str = "[Assistant quote](t3-citation://v1/";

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
