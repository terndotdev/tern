//! How a tool call reads in the timeline, ported from `packages/shared/src/toolActivity.ts`.
//! Every Rust adapter (ACP now, Codex and Claude later) shares it.
//!
//! - this module: Claude's `Skill` tool, the JavaScript REPL tools and how an ACP tool call's
//!   updates merge into its data.
//! - `presentation`: what kind of action a call is, and its summary and detail.
//!
//! Strings are trimmed as JavaScript's `trim` does, and the patterns match white space as
//! JavaScript's `\s` does, so U+FEFF counts as white space and U+0085 does not.

mod presentation;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};
use tern_server_wire::schema::js_trim;

pub use presentation::{
    ClassifyToolActivityInput, SearchToolLabelParts, ToolActivityAction, ToolActivityPresentation,
    ToolActivityPresentationInput, classify_tool_activity, collect_tool_file_paths,
    derive_tool_activity_presentation, format_read_tool_label, format_search_tool_label,
    search_tool_label_parts,
};

/// The characters JavaScript's `\s` matches, for a regex character class.
const JS_SPACE_SET: &str =
    r"\t-\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// A pattern with `{s}` standing for JavaScript's `\s` and `{S}` for its `\S`.
fn js_regex(pattern: &str) -> Regex {
    let pattern = pattern
        .replace("{s}", &format!("[{JS_SPACE_SET}]"))
        .replace("{S}", &format!("[^{JS_SPACE_SET}]"));
    #[expect(
        clippy::expect_used,
        reason = "the fixed tool activity expressions substitute complete whitespace classes only at standalone placeholders"
    )]
    let compiled = Regex::new(&pattern).expect("a valid pattern");
    compiled
}

/// `asRecord`: an object, not an array or `null`.
fn as_record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value?.as_object()
}

/// `asTrimmedString`: a string with something left after trimming.
fn as_trimmed_string(value: Option<&Value>) -> Option<&str> {
    trimmed(value?.as_str())
}

/// `asTrimmedString` for a value already typed as a string.
fn trimmed(value: Option<&str>) -> Option<&str> {
    let trimmed = js_trim(value?);
    (!trimmed.is_empty()).then_some(trimmed)
}

/// `recordHasKeys`.
fn record_has_keys(value: Option<&Map<String, Value>>) -> bool {
    value.is_some_and(|record| !record.is_empty())
}

/// A call of Claude's `Skill` tool: the skill it runs and its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeSkillInvocation {
    pub name: String,
    pub args: Option<String>,
}

/// `claudeSkillInvocation`: the skill a `Skill` call names, if it names one.
pub fn claude_skill_invocation(
    tool_name: Option<&str>,
    input: Option<&Value>,
) -> Option<ClaudeSkillInvocation> {
    if tool_name != Some("Skill") {
        return None;
    }
    let record = as_record(input);
    let name = as_trimmed_string(record.and_then(|record| record.get("skill")))?;
    Some(ClaudeSkillInvocation {
        name: name.to_owned(),
        args: as_trimmed_string(record.and_then(|record| record.get("args"))).map(str::to_owned),
    })
}

/// `isJavaScriptReplTool`.
pub fn is_javascript_repl_tool(tool_name: Option<&str>) -> bool {
    matches!(tool_name, Some("js" | "cua_repl.js" | "node_repl.js"))
}

/// Where a tool's calls come from, as the timeline groups them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSource {
    pub key: &'static str,
    pub name: &'static str,
    pub kind: &'static str,
}

/// `COMPUTER_USE_TOOL_SOURCE`.
pub const COMPUTER_USE_TOOL_SOURCE: ToolSource = ToolSource {
    key: "computer-use",
    name: "Computer Use",
    kind: "computer",
};

static SKY_CALL: LazyLock<Regex> = LazyLock::new(|| js_regex(r"(?-u:\b)sky{s}*\."));
static SKY_IMPORT: LazyLock<Regex> = LazyLock::new(|| js_regex(r#"["']@oai/sky["']"#));

/// `dynamicToolSurface`: `Some("computer")` for a REPL call that drives the computer.
pub fn dynamic_tool_surface(
    tool_name: Option<&str>,
    input: Option<&Value>,
) -> Option<&'static str> {
    if tool_name == Some("cua_repl.js") {
        return Some("computer");
    }
    let code = as_record(input)
        .and_then(|record| record.get("code"))
        .and_then(Value::as_str);
    match code {
        Some(code)
            if is_javascript_repl_tool(tool_name)
                && (SKY_CALL.is_match(code) || SKY_IMPORT.is_match(code)) =>
        {
            Some("computer")
        }
        _ => None,
    }
}

/// `DynamicToolTitle`: what a dynamic tool call is titled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DynamicToolTitle {
    Title(String),
    ComputerUse,
    RunJavaScript,
    Skill { name: String },
}

/// `describeDynamicToolTitle`.
pub fn describe_dynamic_tool_title(
    tool_name: Option<&str>,
    input: Option<&Value>,
    retained_title: Option<&str>,
) -> Option<DynamicToolTitle> {
    if is_javascript_repl_tool(tool_name) {
        let lowered_tool_name = tool_name.unwrap_or_default().to_lowercase();
        let meaningful_title = trimmed(retained_title).filter(|title| {
            let lower = title.to_lowercase();
            lower != "js" && lower != lowered_tool_name
        });
        let shown = as_trimmed_string(as_record(input).and_then(|record| record.get("title")))
            .or(meaningful_title);
        if let Some(shown) = shown {
            return Some(DynamicToolTitle::Title(shown.to_owned()));
        }
        return Some(
            if dynamic_tool_surface(tool_name, input) == Some("computer") {
                DynamicToolTitle::ComputerUse
            } else {
                DynamicToolTitle::RunJavaScript
            },
        );
    }
    claude_skill_invocation(tool_name, input)
        .map(|skill| DynamicToolTitle::Skill { name: skill.name })
}

/// `dynamicToolTitle`: the English title of a dynamic tool call.
pub fn dynamic_tool_title(
    tool_name: Option<&str>,
    input: Option<&Value>,
    retained_title: Option<&str>,
) -> Option<String> {
    Some(
        match describe_dynamic_tool_title(tool_name, input, retained_title)? {
            DynamicToolTitle::Title(title) => title,
            DynamicToolTitle::ComputerUse => "Computer use".to_owned(),
            DynamicToolTitle::RunJavaScript => "Run JavaScript".to_owned(),
            DynamicToolTitle::Skill { name } => format!("Skill: {name}"),
        },
    )
}

/// `mergeToolActivityData`: a tool call's data after an update.
///
/// A null field clears it (ACP v2) and a nonempty `rawInput` replaces the previous one. An empty
/// `rawInput` keeps the previous one; later ACP updates often resend an empty object. Keys come
/// out in the order JavaScript's object spread gives them.
pub fn merge_tool_activity_data(
    previous: Option<&Value>,
    next: Option<&Value>,
) -> Option<Map<String, Value>> {
    let previous_record = as_record(previous);
    let Some(next_record) = as_record(next) else {
        return previous_record.cloned();
    };
    let mut merged = previous_record.cloned().unwrap_or_default();
    for (key, value) in next_record {
        merged.insert(key.clone(), value.clone());
    }
    let mut merged: Map<String, Value> = merged
        .into_iter()
        .filter(|(_, value)| !value.is_null())
        .collect();
    let Some(previous_record) = previous_record else {
        return Some(js_key_order(merged));
    };
    if next_record.get("rawInput").is_some_and(Value::is_null) {
        return Some(js_key_order(merged));
    }
    let previous_input = as_record(previous_record.get("rawInput"));
    let next_input = as_record(next_record.get("rawInput"));
    let raw_input = if record_has_keys(next_input) {
        next_input
    } else {
        previous_input.or(next_input)
    };
    match raw_input {
        Some(raw_input) if !raw_input.is_empty() => {
            // `rawInput` is already a key here, so it keeps its place.
            merged.insert("rawInput".to_owned(), Value::Object(raw_input.clone()));
        }
        _ => {
            merged = merged
                .into_iter()
                .filter(|(key, _)| key != "rawInput")
                .collect();
        }
    }
    Some(js_key_order(merged))
}

/// The order JavaScript gives an object's keys: array indices first, ascending, then the rest in
/// the order they were added.
pub fn js_key_order(map: Map<String, Value>) -> Map<String, Value> {
    if !map.keys().any(|key| array_index(key).is_some()) {
        return map;
    }
    let mut indices = Vec::new();
    let mut rest = Vec::new();
    for (key, value) in map {
        match array_index(&key) {
            Some(index) => indices.push((index, key, value)),
            None => rest.push((key, value)),
        }
    }
    indices.sort_by_key(|(index, _, _)| *index);
    indices
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(rest)
        .collect()
}

/// The array index a key names: a canonical decimal below 2^32 - 1.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index != u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_the_previous_raw_input_when_a_later_update_is_empty_and_replaces_it_otherwise() {
        assert_eq!(
            merge_tool_activity_data(
                Some(&json!({ "rawInput": { "path": "src/a.ts" } })),
                Some(&json!({ "rawInput": {}, "kind": "read" })),
            ),
            json!({ "rawInput": { "path": "src/a.ts" }, "kind": "read" })
                .as_object()
                .cloned(),
        );
        assert_eq!(
            merge_tool_activity_data(
                Some(&json!({ "rawInput": { "path": "src/a.ts" } })),
                Some(&json!({ "rawInput": { "startLine": 4 } })),
            ),
            json!({ "rawInput": { "startLine": 4 } })
                .as_object()
                .cloned(),
        );
    }

    #[test]
    fn merging_clears_null_fields_and_orders_keys_as_javascript_does() {
        let merged = merge_tool_activity_data(
            Some(&json!({ "title": "Read", "kind": "read", "rawInput": { "a": 1 } })),
            Some(&json!({ "kind": null, "status": "done", "2": "x", "1": "y" })),
        )
        .unwrap();
        let keys: Vec<&str> = merged.keys().map(String::as_str).collect();
        assert_eq!(keys, ["1", "2", "title", "rawInput", "status"]);
        assert_eq!(
            merge_tool_activity_data(
                Some(&json!({ "rawInput": { "a": 1 } })),
                Some(&json!({ "rawInput": null })),
            ),
            Some(Map::new()),
        );
        assert_eq!(
            merge_tool_activity_data(Some(&json!({ "a": 1 })), Some(&json!([1]))),
            json!({ "a": 1 }).as_object().cloned(),
        );
    }

    #[test]
    fn recognizes_computer_use_repl_calls_before_result_metadata_exists() {
        assert_eq!(
            dynamic_tool_surface(Some("cua_repl.js"), Some(&json!({}))),
            Some("computer")
        );
        for name in ["node_repl.js", "js"] {
            let surface =
                |code: &str| dynamic_tool_surface(Some(name), Some(&json!({ "code": code })));
            assert_eq!(surface("await sky.get_app_state(app);"), Some("computer"));
            assert_eq!(
                surface("const sky = await import('@oai/sky');"),
                Some("computer")
            );
            assert_eq!(surface("await fs.readFile(path);"), None);
            assert_eq!(surface("await risky.go();"), None);
        }
        assert_eq!(
            dynamic_tool_surface(
                Some("github.js"),
                Some(&json!({ "code": "await sky.click(app);" }))
            ),
            None,
        );
    }

    #[test]
    fn titles_repl_and_skill_calls() {
        let title = |tool: &str, input: Value, retained: Option<&str>| {
            dynamic_tool_title(Some(tool), Some(&input), retained)
        };
        assert_eq!(
            title("js", json!({}), Some(" JS ")).as_deref(),
            Some("Run JavaScript")
        );
        assert_eq!(
            title("node_repl.js", json!({}), Some("Node_Repl.js")).as_deref(),
            Some("Run JavaScript")
        );
        assert_eq!(
            title("js", json!({}), Some("Check the page")).as_deref(),
            Some("Check the page")
        );
        assert_eq!(
            title("js", json!({ "title": "\u{FEFF}Mine " }), Some("Other")).as_deref(),
            Some("Mine")
        );
        assert_eq!(
            title("cua_repl.js", json!({}), None).as_deref(),
            Some("Computer use")
        );
        assert_eq!(
            title("Skill", json!({ "skill": " review " }), None).as_deref(),
            Some("Skill: review")
        );
        assert_eq!(title("Skill", json!({ "skill": " " }), None), None);
        assert_eq!(title("Bash", json!({}), None), None);
    }
}
