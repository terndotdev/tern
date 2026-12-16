//! `orchestration.getTurnItem`: one turn item, read from the
//! projection and sent as upstream sends it.
//!
//! Upstream reads the row's `payload_json`, decodes it with
//! `OrchestrationV2TurnItemJson`, bounds its long fields with
//! `projectTurnItemForDetail` (`orchestration-v2/WireProjection.ts`) and
//! encodes it with `OrchestrationV2TurnItem`. Rust does the same for the
//! three item types tern fetches (`command_execution`, `file_change` and
//! `dynamic_tool`, see `needs_fetch` in `tern-conversation`) and refuses
//! every other type, so it ports only what tern needs.
//!
//! Before it reads, upstream imports a V1 thread's transcript when its import
//! is pending (`ensureProjectionTranscript` in
//! `ThreadManagementService.ts`); own mode does that first (`own::legacy`).

use rusqlite::OptionalExtension;
use serde_json::{Map, Value};

use tern_server_store::Snapshot;
use tern_server_wire::schema::{
    self, Field, Kind, Stage, TRIMMED, encode_struct, js_trim, nullable, optional, required,
    utf16_len,
};

/// The method's input, as `OrchestrationV2GetTurnItemInput` decodes it.
#[derive(Debug, PartialEq)]
pub struct Input {
    pub thread_id: String,
    pub item_id: String,
}

impl Input {
    /// `None` for a payload upstream would refuse.
    pub fn read(payload: &Value) -> Option<Self> {
        let object = payload.as_object()?;
        let id = |key| {
            schema::encode(&TRIMMED, object.get(key)?).map(|id| match id {
                Value::String(id) => id,
                _ => unreachable!("a trimmed string encodes to a string"),
            })
        };
        if object
            .get("revision")
            .is_some_and(|revision| !revision.is_string())
        {
            return None;
        }
        Some(Self {
            thread_id: id("threadId")?,
            item_id: id("itemId")?,
        })
    }
}

/// What the projection holds for an input.
#[derive(Debug, PartialEq)]
pub enum Row {
    /// The thread's V1 transcript is still to be imported, which upstream
    /// does before it reads.
    ImportPending,
    Missing,
    Payload(String),
}

/// Reads the row in one snapshot, after the same import check upstream
/// makes.
pub fn read(snapshot: &Snapshot<'_>, input: &Input) -> rusqlite::Result<Row> {
    let pending = snapshot
        .prepare_cached(
            "SELECT transcript_imported_at IS NULL FROM orchestration_v2_legacy_imports \
             WHERE thread_id = ?1 LIMIT 1",
        )?
        .query_row([&input.thread_id], |row| row.get::<_, bool>(0))
        .optional()?;
    if pending == Some(true) {
        return Ok(Row::ImportPending);
    }
    let payload = snapshot
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE turn_item_id = ?1 AND thread_id = ?2",
        )?
        .query_row([&input.item_id, &input.thread_id], |row| {
            row.get::<_, String>(0)
        })
        .optional()?;
    Ok(payload.map_or(Row::Missing, Row::Payload))
}

/// The method's answer, `{ item }`, or `None` when upstream must answer.
pub fn answer(row: &Row) -> Option<Value> {
    let item = match row {
        Row::ImportPending => return None,
        Row::Missing => Value::Null,
        Row::Payload(payload) => Value::Object(detail(payload)?),
    };
    let mut answer = Map::new();
    answer.insert("item".to_owned(), item);
    Some(Value::Object(answer))
}

/// A stored item as upstream sends it from `getTurnItem`.
pub fn detail(payload: &str) -> Option<Map<String, Value>> {
    let stored: Value = serde_json::from_str(payload).ok()?;
    // Upstream wrote the row with `JSON.stringify`. When serde writes it back
    // to the same text, its numbers and strings print as JavaScript prints
    // them, so every value copied below does too.
    if serde_json::to_string(&stored).ok()? != payload {
        return None;
    }
    let object = stored.as_object()?;
    let fields = fields(object.get("type")?.as_str()?)?;
    let mut item = encode_struct(fields, object, Stage::Decode)?;
    match object["type"].as_str()? {
        // `{ ...item, input: …, output: … }`: an output that was missing is
        // now there as `undefined`, which goes out as `null`.
        "command_execution" => {
            let input = item.get("input")?.as_str()?;
            item.insert("input".to_owned(), Value::String(bound(input)));
            let output = match item.get("output") {
                Some(output) => Value::String(bound(output.as_str()?)),
                None => Value::Null,
            };
            item.insert("output".to_owned(), output);
        }
        "file_change" => {
            let diff = item
                .get("diffStr")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(diff) = &diff {
                item.insert("diffStr".to_owned(), Value::String(bound(diff)));
            }
            let blank = diff.as_deref().is_none_or(|diff| js_trim(diff).is_empty());
            for key in ["oldStr", "newStr"] {
                // The wire projection drops both; the detail puts them back
                // only when there is no diff to show.
                match item.get(key).and_then(Value::as_str) {
                    Some(text) if blank => {
                        let text = bound(text);
                        item.insert(key.to_owned(), Value::String(text));
                    }
                    _ => {
                        item.shift_remove(key);
                    }
                }
            }
        }
        "dynamic_tool" => {
            let input = bound_value(item.get("input")?);
            item.insert("input".to_owned(), input);
            let output = item.get("output").map_or(Value::Null, bound_tool_output);
            item.insert("output".to_owned(), output);
        }
        _ => return None,
    }
    // The wire schema writes fields in its own order, whatever order the
    // projection left them in.
    encode_struct(fields, &item, Stage::Wire)
}

fn fields(kind: &str) -> Option<&'static [Field]> {
    match kind {
        "command_execution" => Some(COMMAND_EXECUTION),
        "file_change" => Some(FILE_CHANGE),
        "dynamic_tool" => Some(DYNAMIC_TOOL),
        _ => None,
    }
}

// `OrchestrationV2TurnItemBaseFields` and the members of
// `OrchestrationV2TurnItem` in `packages/contracts/src/orchestrationV2.ts`.
// The stored schema has the same fields in the same order.

const TRIMMED_4096: Kind = Kind::Trimmed { max: Some(4096) };

const NATIVE_APP: Kind = Kind::Tagged(&[
    ("app-id", &[required("appId", Kind::AppId)]),
    (
        "display-name",
        &[required("displayName", Kind::Trimmed { max: Some(160) })],
    ),
]);

const TOOL_ICON: Kind = Kind::Tagged(&[
    (
        "website",
        &[
            required("pageUrl", TRIMMED_4096),
            optional("faviconUrl", TRIMMED_4096),
            optional("faviconUrlDark", TRIMMED_4096),
        ],
    ),
    ("native-app", &[required("app", NATIVE_APP)]),
    (
        "themed-logo",
        &[
            required("logoUrl", TRIMMED_4096),
            optional("logoUrlDark", TRIMMED_4096),
        ],
    ),
]);

const NON_NEGATIVE: Kind = Kind::Int { min: Some(0) };

macro_rules! turn_item {
    ($kind:literal, $($field:expr),* $(,)?) => {
        &[
            optional(
                "deferredWork",
                Kind::Struct(&[
                    required("cursor", TRIMMED),
                    required("itemCount", Kind::Int { min: Some(1) }),
                    required("lastOrdinal", NON_NEGATIVE),
                ]),
            ),
            optional("toolNonExecutionKind", Kind::String),
            optional("toolSurface", Kind::Literal(&["browser", "computer"])),
            optional("toolIcon", TOOL_ICON),
            optional(
                "toolSource",
                Kind::Struct(&[
                    required("key", Kind::Trimmed { max: Some(512) }),
                    required("name", Kind::Trimmed { max: Some(160) }),
                    required("kind", Kind::Literal(&["browser", "computer", "integration"])),
                    optional("icon", TOOL_ICON),
                ]),
            ),
            required("id", TRIMMED),
            required("threadId", TRIMMED),
            nullable("runId", TRIMMED),
            nullable("nodeId", TRIMMED),
            nullable("providerThreadId", TRIMMED),
            nullable("providerTurnId", TRIMMED),
            nullable(
                "nativeItemRef",
                Kind::Struct(&[
                    required("driver", Kind::Slug),
                    nullable("nativeId", TRIMMED),
                    required("strength", Kind::Literal(&["strong", "weak", "none"])),
                    optional("fingerprint", TRIMMED),
                    optional("ordinal", NON_NEGATIVE),
                ]),
            ),
            nullable("parentItemId", TRIMMED),
            required("ordinal", NON_NEGATIVE),
            required(
                "status",
                Kind::Literal(&[
                    "idle",
                    "pending",
                    "running",
                    "waiting",
                    "completed",
                    "failed",
                    "cancelled",
                    "interrupted",
                ]),
            ),
            nullable("title", Kind::String),
            nullable("startedAt", Kind::DateTime),
            nullable("completedAt", Kind::DateTime),
            required("updatedAt", Kind::DateTime),
            required("type", Kind::Literal(&[$kind])),
            $($field),*
        ]
    };
}

const FILE_CHANGE: &[Field] = turn_item!(
    "file_change",
    required("fileName", TRIMMED),
    optional("additions", NON_NEGATIVE),
    optional("deletions", NON_NEGATIVE),
    optional("diffStr", Kind::String),
    optional("oldStr", Kind::String),
    optional("newStr", Kind::String),
    optional(
        "changes",
        Kind::Array(&Kind::Struct(&[
            required("operation", TRIMMED),
            required("path", TRIMMED),
            optional("oldPath", TRIMMED),
            optional("fileType", TRIMMED),
            optional("mimeType", TRIMMED),
        ])),
    ),
);

const COMMAND_EXECUTION: &[Field] = turn_item!(
    "command_execution",
    required("input", Kind::String),
    optional("output", Kind::String),
    optional("outputOmitted", Kind::Boolean),
    optional("outputIndicatesFailure", Kind::Boolean),
    optional("exitCode", Kind::Int { min: None }),
    optional("monitor", Kind::Boolean),
    optional("completionWake", Kind::Literal(&["always"])),
);

const DYNAMIC_TOOL: &[Field] = turn_item!(
    "dynamic_tool",
    nullable("toolName", TRIMMED),
    optional("viewedImagePath", TRIMMED),
    required("input", Kind::Unknown),
    optional("output", Kind::Unknown),
    optional("outputOmitted", Kind::Boolean),
);

// `WireProjection.ts`.

/// `MAX_ON_DEMAND_BYTES`: what one fetched field may hold.
const MAX_ON_DEMAND_BYTES: usize = 256 * 1024;
const TRUNCATION_MARKER: &str = "\n… output truncated for transport";

/// `truncateDetail(text, MAX_ON_DEMAND_BYTES)`.
fn bound(text: &str) -> String {
    truncate(text, MAX_ON_DEMAND_BYTES)
}

/// `truncateDetail`: at most `max_bytes` of UTF-8, the marker included.
///
/// Upstream cuts the string to `budget` UTF-16 units, encodes it (a pair cut
/// in half becomes U+FFFD), cuts the bytes to `budget`, decodes them (a
/// sequence cut short becomes U+FFFD) and drops one U+FFFD at the end.
pub fn truncate(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let budget = max_bytes - TRUNCATION_MARKER.len();
    let mut bytes = Vec::with_capacity(budget + 4);
    let mut units = 0;
    for c in text.chars() {
        if units == budget || bytes.len() >= budget {
            break;
        }
        if units + c.len_utf16() > budget {
            bytes.extend_from_slice("\u{FFFD}".as_bytes());
            break;
        }
        units += c.len_utf16();
        let mut buffer = [0; 4];
        bytes.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
    }
    bytes.truncate(budget);
    let mut prefix = String::from_utf8_lossy(&bytes).into_owned();
    if prefix.ends_with('\u{FFFD}') {
        prefix.pop();
    }
    prefix.push_str(TRUNCATION_MARKER);
    prefix
}

/// `JSON.stringify(value)`. The stored text passed the round trip in
/// `detail`, so serde writes what JavaScript wrote.
fn json(value: &Value) -> String {
    value.to_string()
}

/// `boundDynamicValue`: a string is cut, and any other value too large for
/// one field becomes its cut JSON text.
pub(crate) fn bound_value(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(bound(text)),
        other => {
            let text = json(other);
            if text.len() <= MAX_ON_DEMAND_BYTES {
                other.clone()
            } else {
                Value::String(bound(&text))
            }
        }
    }
}

/// `boundToolOutput`: an MCP app keeps its result unless it is too large.
pub(crate) fn bound_tool_output(output: &Value) -> Value {
    let Some(object) = output
        .as_object()
        .filter(|object| object.contains_key("result"))
    else {
        return bound_tool_result(output);
    };
    let Some(app) = mcp_app_entry(object).and_then(mcp_app_reference) else {
        return bound_tool_result(output);
    };
    let result = &object["result"];
    let fits = bound_value(result) == *result;
    let mut bounded = Map::new();
    bounded.insert(MCP_APP_OUTPUT_KEY.to_owned(), Value::Object(app));
    bounded.insert(
        "result".to_owned(),
        if fits {
            result.clone()
        } else {
            bound_tool_result(result)
        },
    );
    Value::Object(bounded)
}

/// `boundToolResult`: image data leaves, and output cut to text keeps a
/// marker for each image, so clients still load them by index.
fn bound_tool_result(output: &Value) -> Value {
    let omitted = omit_image_data(output);
    let bounded = bound_value(&omitted);
    if !bounded.is_string() || omitted.is_string() {
        return bounded;
    }
    let images = images(&omitted);
    if images.is_empty() {
        return bounded;
    }
    let mut blocks = vec![serde_json::json!({ "type": "text", "text": bounded })];
    blocks.extend(
        images
            .into_iter()
            .map(|image| serde_json::json!({ "type": "image", "mimeType": image.mime_type })),
    );
    Value::Array(blocks)
}

// `packages/shared/src/toolOutput.ts`.

const MAX_TOOL_OUTPUT_IMAGES: usize = 8;
const SUPPORTED_IMAGE_TYPES: &[&str] = &["image/gif", "image/jpeg", "image/png", "image/webp"];

pub(crate) struct Image<'a> {
    pub(crate) mime_type: String,
    pub(crate) data: Option<&'a str>,
}

/// `readToolOutputImage`: raster images only.
pub(crate) fn read_image(block: &Value) -> Option<Image<'_>> {
    let block = block.as_object()?;
    if block.get("type")?.as_str()? != "image" {
        return None;
    }
    let source = block.get("source").and_then(Value::as_object);
    if let Some(source) = source
        && source.get("type").and_then(Value::as_str) != Some("base64")
    {
        return None;
    }
    let (mime_type, data) = match source {
        Some(source) => (source.get("media_type"), source.get("data")),
        None => (block.get("mimeType"), block.get("data")),
    };
    // `toLowerCase`, which for these types is ASCII.
    let mime_type = mime_type?.as_str()?.to_lowercase();
    SUPPORTED_IMAGE_TYPES
        .contains(&mime_type.as_str())
        .then(|| Image {
            mime_type,
            data: data.and_then(Value::as_str),
        })
}

/// `outputBlocks`.
fn blocks(value: &Value) -> &[Value] {
    match value {
        Value::Array(blocks) => blocks,
        Value::Object(object) => match object.get("content") {
            Some(Value::Array(blocks)) => blocks,
            _ => std::slice::from_ref(value),
        },
        _ => std::slice::from_ref(value),
    }
}

/// `toolOutputImages`.
pub(crate) fn images(value: &Value) -> Vec<Image<'_>> {
    blocks(value)
        .iter()
        .filter_map(read_image)
        .take(MAX_TOOL_OUTPUT_IMAGES)
        .collect()
}

/// `omitToolOutputImageData`.
pub(crate) fn omit_image_data(value: &Value) -> Value {
    let omit = |block: &Value| match read_image(block) {
        Some(Image {
            mime_type,
            data: Some(_),
        }) => serde_json::json!({ "type": "image", "mimeType": mime_type }),
        _ => block.clone(),
    };
    match value {
        Value::Array(blocks) => Value::Array(blocks.iter().map(omit).collect()),
        Value::Object(object) => {
            let Some(Value::Array(content)) = object.get("content") else {
                return omit(value);
            };
            let mut object = object.clone();
            let content = Value::Array(content.iter().map(omit).collect());
            object.insert("content".to_owned(), content);
            Value::Object(object)
        }
        other => omit(other),
    }
}

// `packages/shared/src/mcpApp.ts`.

pub(crate) const MCP_APP_OUTPUT_KEY: &str = "ternMcpApp";
/// The name it had before, which stored items still use.
pub(crate) const FORMER_MCP_APP_OUTPUT_KEY: &str = "t3McpApp";

/// The MCP app a tool's output names, under either key.
pub(crate) fn mcp_app_entry(output: &Map<String, Value>) -> Option<&Value> {
    output
        .get(MCP_APP_OUTPUT_KEY)
        .or_else(|| output.get(FORMER_MCP_APP_OUTPUT_KEY))
}

/// `readMcpAppReference`.
pub(crate) fn mcp_app_reference(value: &Value) -> Option<Map<String, Value>> {
    let object = value.as_object()?;
    let name = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .filter(|name| !js_trim(name).is_empty() && utf16_len(name) <= 256)
    };
    let (attachment_id, server, tool) = (name("attachmentId")?, name("server")?, name("tool")?);
    let resource_uri = object
        .get("resourceUri")
        .and_then(Value::as_str)
        .filter(|uri| utf16_len(uri) <= 4096 && uri.starts_with("ui://"))?;
    let mut app = Map::new();
    app.insert("attachmentId".to_owned(), attachment_id.into());
    app.insert("server".to_owned(), server.into());
    app.insert("tool".to_owned(), tool.into());
    app.insert("resourceUri".to_owned(), resource_uri.into());
    if let Some(csp) = object.get("csp").and_then(Value::as_object) {
        let mut read = Map::new();
        for key in [
            "connectDomains",
            "resourceDomains",
            "frameDomains",
            "baseUriDomains",
        ] {
            let Some(Value::Array(domains)) = csp.get(key) else {
                continue;
            };
            let domains: Vec<Value> = domains
                .iter()
                .filter(|domain| {
                    domain
                        .as_str()
                        .is_some_and(|domain| utf16_len(domain) <= 256 && is_domain(domain))
                })
                .take(32)
                .cloned()
                .collect();
            if !domains.is_empty() {
                read.insert(key.to_owned(), Value::Array(domains));
            }
        }
        if !read.is_empty() {
            app.insert("csp".to_owned(), Value::Object(read));
        }
    }
    if let Some(permissions) = object.get("permissions").and_then(Value::as_object) {
        let mut read = Map::new();
        for key in ["camera", "microphone", "geolocation", "clipboardWrite"] {
            if permissions.get(key).is_some_and(Value::is_object) {
                read.insert(key.to_owned(), Value::Object(Map::new()));
            }
        }
        if !read.is_empty() {
            app.insert("permissions".to_owned(), Value::Object(read));
        }
    }
    if let Some(Value::Bool(prefers)) = object.get("prefersBorder") {
        app.insert("prefersBorder".to_owned(), Value::Bool(*prefers));
    }
    Some(app)
}

/// `DOMAIN_PATTERN`: a scheme-qualified origin, with an optional `*.`.
fn is_domain(domain: &str) -> bool {
    static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        #[expect(clippy::expect_used, reason = "The domain pattern is a fixed literal")]
        regex::Regex::new(
            r"(?i-u)^(?:https?|wss?)://(?:\*\.)?[a-z0-9-]+(?:\.[a-z0-9-]+)*(?::[0-9]{1,5})?$",
        )
        .expect("the pattern compiles")
    });
    PATTERN.is_match(domain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base(kind: &str) -> Value {
        json!({
            "id": "item-1",
            "threadId": "thread-1",
            "runId": null,
            "nodeId": null,
            "providerThreadId": null,
            "providerTurnId": null,
            "nativeItemRef": null,
            "parentItemId": null,
            "ordinal": 1,
            "status": "completed",
            "title": null,
            "startedAt": null,
            "completedAt": "2026-12-02T05:00:00.000Z",
            "updatedAt": "2026-12-02T05:00:00.000Z",
            "type": kind,
        })
    }

    fn with(kind: &str, fields: Value) -> String {
        let mut item = base(kind);
        item.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        serde_json::to_string(&item).unwrap()
    }

    #[test]
    fn short_text_is_kept_and_long_text_is_cut_to_the_budget() {
        assert_eq!(truncate("short", 64), "short");
        let cut = truncate(&"a".repeat(100), 64);
        assert_eq!(cut.len(), 64);
        assert!(cut.ends_with(TRUNCATION_MARKER));
        // A three-byte character across the cut becomes U+FFFD, which is
        // dropped.
        let budget = 64 - TRUNCATION_MARKER.len();
        let text = format!("{}가{}", "a".repeat(budget - 1), "b".repeat(80));
        assert_eq!(
            truncate(&text, 64),
            format!("{}{TRUNCATION_MARKER}", "a".repeat(budget - 1))
        );
        // A pair cut in half by the UTF-16 budget leaves its own U+FFFD, and
        // only one is dropped.
        let text = format!("{}😀{}", "😀".repeat(budget / 2), "b".repeat(80));
        let cut = truncate(&text, 64);
        assert!(cut.len() <= 64);
        assert!(!cut.trim_end_matches(TRUNCATION_MARKER).contains('\u{FFFD}'));
    }

    #[test]
    fn other_item_types_and_rows_upstream_would_refuse_go_upstream() {
        assert_eq!(
            detail(&with("reasoning", json!({"text": "", "streaming": false}))),
            None
        );
        assert_eq!(detail(&with("command_execution", json!({}))), None);
        assert_eq!(detail("{\"type\": \"command_execution\"}"), None);
        // Text that serde would print differently from JavaScript.
        let item = with("dynamic_tool", json!({"toolName": null, "input": {"x": 1}}));
        assert!(detail(&item).is_some());
        assert_eq!(detail(&item.replace(r#""x":1"#, r#""x":1.50"#)), None);
        assert_eq!(detail("not json"), None);
    }

    #[test]
    fn a_missing_item_is_null_and_a_pending_import_goes_upstream() {
        assert_eq!(answer(&Row::Missing), Some(json!({ "item": null })));
        assert_eq!(answer(&Row::ImportPending), None);
    }

    #[test]
    fn old_and_new_text_show_only_without_a_diff() {
        let both = detail(&with(
            "file_change",
            json!({"fileName": "a.rs", "diffStr": "@@", "oldStr": "a", "newStr": "b"}),
        ))
        .unwrap();
        assert_eq!(both.get("diffStr"), Some(&json!("@@")));
        assert!(!both.contains_key("oldStr") && !both.contains_key("newStr"));
        let blank = detail(&with(
            "file_change",
            json!({"fileName": "a.rs", "diffStr": " ", "oldStr": "a", "newStr": "b"}),
        ))
        .unwrap();
        assert_eq!(blank.get("oldStr"), Some(&json!("a")));
        assert_eq!(blank.get("newStr"), Some(&json!("b")));
    }

    #[test]
    fn image_data_leaves_tool_output_cut_to_text() {
        let big = "x".repeat(MAX_ON_DEMAND_BYTES);
        let output = json!({"content": [
            {"type": "text", "text": big},
            {"type": "image", "mimeType": "IMAGE/PNG", "data": "AAAA"},
            {"type": "image", "mimeType": "image/svg+xml", "data": "AAAA"},
        ]});
        let bounded = bound_tool_output(&output);
        let blocks = bounded.as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert!(
            blocks[0]["text"]
                .as_str()
                .unwrap()
                .ends_with(TRUNCATION_MARKER)
        );
        assert_eq!(blocks[1], json!({"type": "image", "mimeType": "image/png"}));
        // Small output loses its image data too; an app's result keeps it.
        let image = json!({"type": "image", "mimeType": "image/png", "data": "AAAA"});
        assert_eq!(
            bound_tool_output(&json!([image])),
            json!([{"type": "image", "mimeType": "image/png"}])
        );
        let app = json!({"attachmentId": "a", "server": "s", "tool": "t", "resourceUri": "ui://x"});
        let output = json!({"result": [image], "t3McpApp": app});
        assert_eq!(bound_tool_output(&output)["result"], json!([image]));
    }

    #[test]
    fn an_app_reference_is_read_as_upstream_reads_it() {
        let output = json!({
            "result": "done",
            "t3McpApp": {
                "prefersBorder": true,
                "tool": "t",
                "server": "s",
                "attachmentId": "a",
                "resourceUri": "ui://app",
                "csp": {"connectDomains": ["https://*.example.com", "ftp://x", 3], "frameDomains": []},
                "permissions": {"camera": {"x": 1}, "microphone": true},
                "extra": 1,
            },
        });
        assert_eq!(
            serde_json::to_string(&bound_tool_output(&output)).unwrap(),
            r#"{"ternMcpApp":{"attachmentId":"a","server":"s","tool":"t","resourceUri":"ui://app","csp":{"connectDomains":["https://*.example.com"]},"permissions":{"camera":{}},"prefersBorder":true},"result":"done"}"#
        );
        let not_an_app = json!({"result": "done", "t3McpApp": {"resourceUri": "https://x"}});
        assert_eq!(bound_tool_output(&not_an_app), not_an_app);
    }

    #[test]
    fn input_reads_trimmed_ids_and_refuses_what_upstream_refuses() {
        assert_eq!(
            Input::read(&json!({"threadId": " t ", "itemId": "i", "revision": "r", "x": 1})),
            Some(Input {
                thread_id: "t".to_owned(),
                item_id: "i".to_owned(),
            })
        );
        for refused in [
            json!({"threadId": "t"}),
            json!({"threadId": "t", "itemId": " "}),
            json!({"threadId": "t", "itemId": "i", "revision": 1}),
            json!([]),
        ] {
            assert_eq!(Input::read(&refused), None, "{refused}");
        }
    }
}
