//! Antigravity's `swarm` board tools: which tool calls are one, and the titles legacy swarm tools
//! show.

use serde_json::{Map, Value, json};
use tern_server_acp_core::model::AcpToolCallState;
use tern_server_acp_core::model::js::js_trim;

use super::text::{TOOL_TEXT_LIMIT, bound_antigravity_tool_text};

/// `AntigravitySwarmToolName`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AntigravitySwarmToolName {
    Swarm,
    PostMessage,
    ReadBoard,
    SwarmWait,
}

impl AntigravitySwarmToolName {
    /// The tool's name, as agy sends it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Swarm => "swarm",
            Self::PostMessage => "post_message",
            Self::ReadBoard => "read_board",
            Self::SwarmWait => "swarm_wait",
        }
    }

    /// `isSwarmToolName`.
    fn parse(value: Option<&Value>) -> Option<Self> {
        match value?.as_str()? {
            "swarm" => Some(Self::Swarm),
            "post_message" => Some(Self::PostMessage),
            "read_board" => Some(Self::ReadBoard),
            "swarm_wait" => Some(Self::SwarmWait),
            _ => None,
        }
    }

    /// `LEGACY_SWARM_TITLE_TO_TOOL`.
    fn of_legacy_title(title: Option<&str>) -> Option<Self> {
        let tool = match js_trim(title?) {
            "Running swarm" | "Run swarm?" | "Run swarm" => Self::Swarm,
            "Running post_message" | "Run post_message?" | "Run post_message" => Self::PostMessage,
            "Running read_board" | "Run read_board?" | "Run read_board" => Self::ReadBoard,
            "Running swarm_wait" | "Run swarm_wait?" | "Run swarm_wait" => Self::SwarmWait,
            _ => return None,
        };
        Some(tool)
    }
}

/// A swarm tool call as `identifyAntigravitySwarmToolCall` reads it.
pub(crate) struct SwarmToolCall {
    pub tool: AntigravitySwarmToolName,
    pub action: Option<String>,
    pub mcp: bool,
}

fn is_object(value: Option<&Value>) -> bool {
    // `Predicate.isObject` holds for arrays too.
    matches!(value, Some(Value::Object(_) | Value::Array(_)))
}

/// `readToolMeta`: the raw update's `_meta`, else the call's own.
pub(crate) fn read_tool_meta<'a>(
    tool_call: &'a AcpToolCallState,
    raw_payload: Option<&'a Value>,
) -> Option<&'a Value> {
    let update = raw_payload
        .filter(|payload| is_object(Some(payload)))
        .and_then(|payload| payload.get("update"));
    if is_object(update)
        && let Some(meta) = update.and_then(|update| update.get("_meta"))
    {
        return Some(meta);
    }
    tool_call
        .data
        .get("meta")
        .filter(|meta| !meta.is_null())
        .or_else(|| tool_call.data.get("_meta"))
}

pub(crate) fn is_mcp_meta(meta: Option<&Value>) -> bool {
    meta.and_then(|meta| meta.get("is_mcp_tool_call")) == Some(&Value::Bool(true))
}

/// A string field, trimmed.
pub(crate) fn trimmed<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a str> {
    value
        .and_then(|value| value.get(key))
        .and_then(Value::as_str)
        .map(js_trim)
}

/// `identifyAntigravitySwarmToolCall`.
pub(crate) fn identify_swarm_tool_call(
    tool_call: &AcpToolCallState,
    raw_payload: Option<&Value>,
) -> Option<SwarmToolCall> {
    let meta = read_tool_meta(tool_call, raw_payload);
    let mcp = is_mcp_meta(meta);
    let swarm_meta = meta
        .and_then(|meta| meta.get("antigravity"))
        .and_then(|antigravity| antigravity.get("swarm"));
    let tool = AntigravitySwarmToolName::parse(swarm_meta.and_then(|swarm| swarm.get("tool")))
        .or_else(|| AntigravitySwarmToolName::of_legacy_title(tool_call.title.as_deref()))?;
    let kind = tool_call.kind.as_deref();
    let kind_fits = match tool {
        AntigravitySwarmToolName::Swarm | AntigravitySwarmToolName::PostMessage => {
            matches!(kind, None | Some("other"))
        }
        AntigravitySwarmToolName::ReadBoard => matches!(kind, None | Some("other" | "read")),
        AntigravitySwarmToolName::SwarmWait => matches!(kind, None | Some("other" | "think")),
    };
    if !kind_fits {
        return None;
    }
    let meta_action = trimmed(swarm_meta, "action").filter(|action| !action.is_empty());
    let input_action = trimmed(tool_call.data.get("rawInput"), "action");
    Some(SwarmToolCall {
        tool,
        action: meta_action.or(input_action).map(str::to_owned),
        mcp,
    })
}

/// `String(count)` for a whole count, as JavaScript writes it.
fn js_count(count: f64) -> String {
    if count.abs() < 1e21 {
        format!("{count}")
    } else {
        format!("{count:e}").replacen('e', "e+", 1)
    }
}

/// `formatSwarmToolPresentation`: the kind and title a legacy swarm tool shows.
fn format_swarm_tool_presentation(
    tool: AntigravitySwarmToolName,
    action: Option<&str>,
    raw_input: Option<&Value>,
) -> (&'static str, String) {
    let input = raw_input.filter(|input| is_object(Some(input)));
    let text = |key: &str| trimmed(input, key).unwrap_or("");
    let handle = |key: &str| text(key).strip_prefix('@').unwrap_or(text(key)).to_owned();
    let channel = || {
        text("channel")
            .strip_prefix('#')
            .unwrap_or(text("channel"))
            .to_owned()
    };
    let other = |title: String| ("other", title);
    match tool {
        AntigravitySwarmToolName::Swarm => {
            let name = handle("name");
            match action.map(str::to_lowercase).as_deref() {
                Some("add") => {
                    let tasks = input
                        .and_then(|input| input.get("tasks"))
                        .and_then(Value::as_array)
                        .map_or(0.0, |tasks| tasks.len() as f64);
                    let n = input
                        .and_then(|input| input.get("n"))
                        .and_then(Value::as_f64)
                        .map_or(0.0, f64::trunc);
                    let count = tasks.max(n);
                    let shown = js_count(count);
                    if count > 1.0 && !name.is_empty() {
                        other(format!("Add {shown} swarm workers (@{name}-1..{shown})"))
                    } else if count > 1.0 {
                        other(format!("Add {shown} swarm workers"))
                    } else if !name.is_empty() {
                        other(format!("Add swarm worker @{name}"))
                    } else {
                        other("Add swarm worker".to_owned())
                    }
                }
                Some("kill") if !name.is_empty() => other(format!("Stop swarm worker @{name}")),
                Some("kill") => other("Stop swarm worker".to_owned()),
                Some("status") => other("Check swarm status".to_owned()),
                Some("models") => other("List swarm models".to_owned()),
                Some("model") => {
                    let model = text("model");
                    other(match (name.is_empty(), model.is_empty()) {
                        (false, false) => format!("Switch @{name} model to {model}"),
                        (false, true) => format!("Switch swarm model for @{name}"),
                        (true, false) => format!("Switch swarm model to {model}"),
                        (true, true) => "Switch swarm model".to_owned(),
                    })
                }
                Some("title") => {
                    let title = text("title");
                    other(if title.is_empty() {
                        "Set swarm title".to_owned()
                    } else {
                        format!("Set swarm title \"{title}\"")
                    })
                }
                Some("channel") => {
                    let op = text("op");
                    let channel = channel();
                    other(match (op.is_empty(), channel.is_empty()) {
                        (false, false) => format!("Swarm channel {op} #{channel}"),
                        (false, true) => format!("Swarm channel {op}"),
                        (true, _) => "Manage swarm channels".to_owned(),
                    })
                }
                Some("join") => {
                    let swarm = text("swarm");
                    other(if swarm.is_empty() {
                        "Join swarm".to_owned()
                    } else {
                        format!("Join swarm {swarm}")
                    })
                }
                _ => other("Run swarm".to_owned()),
            }
        }
        AntigravitySwarmToolName::PostMessage => {
            let channel = channel();
            other(if !channel.is_empty() && channel != "main" {
                format!("Post to #{channel}")
            } else {
                "Post to swarm board".to_owned()
            })
        }
        AntigravitySwarmToolName::ReadBoard => {
            if input.and_then(|input| input.get("status")) == Some(&Value::Bool(true)) {
                return other("Read swarm status".to_owned());
            }
            let channel = channel();
            other(
                if !channel.is_empty() && channel != "main" && channel != "*" {
                    format!("Read #{channel}")
                } else {
                    "Read swarm board".to_owned()
                },
            )
        }
        AntigravitySwarmToolName::SwarmWait => ("think", "Wait for swarm board".to_owned()),
    }
}

/// `{ ...value }` of a value `Predicate.isObject` accepts: an array spreads its indices.
pub(crate) fn js_spread(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(object)) => object.clone(),
        Some(Value::Array(entries)) => entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (index.to_string(), entry.clone()))
            .collect(),
        _ => Map::new(),
    }
}

/// `normalizeAntigravitySwarmToolPresentation`: a legacy swarm tool's kind and title, with the
/// tool recorded in its `meta`.
pub(crate) fn normalize_swarm_tool_presentation(tool_call: AcpToolCallState) -> AcpToolCallState {
    let Some(swarm) = identify_swarm_tool_call(&tool_call, None).filter(|swarm| !swarm.mcp) else {
        return tool_call;
    };
    if AntigravitySwarmToolName::of_legacy_title(tool_call.title.as_deref()).is_none() {
        return tool_call;
    }
    let (kind, title) = format_swarm_tool_presentation(
        swarm.tool,
        swarm.action.as_deref(),
        tool_call.data.get("rawInput"),
    );
    let mut meta = js_spread(tool_call.data.get("meta"));
    let mut antigravity = js_spread(meta.get("antigravity"));
    let mut swarm_record = json!({ "tool": swarm.tool.as_str() });
    if let Some(action) = swarm.action {
        swarm_record["action"] = Value::String(action);
    }
    antigravity.insert("swarm".to_owned(), swarm_record);
    meta.insert("antigravity".to_owned(), Value::Object(antigravity));
    let mut data = tool_call.data;
    data.insert("meta".to_owned(), Value::Object(meta));
    AcpToolCallState {
        kind: Some(kind.to_owned()),
        title: Some(bound_antigravity_tool_text(&title, TOOL_TEXT_LIMIT)),
        data,
        ..tool_call
    }
}
