//! What an ACP `session/update` notification means to tern (`parseSessionUpdateEvent` in
//! upstream's `runtimeModel.ts`): mode and config changes, plans, tool calls, message and thought
//! text, usage, session info, notices and updates this client does not know.

use serde_json::{Map, Value};

use super::config::parse_session_mode_state_parts;
use super::content::{acp_content_block_display_text, joined_display_text};
use super::js::{bounded_trimmed, js_prefix, js_trim, str_field};
use super::tool_call::{AcpToolCallState, AcpToolCallStatus, ToolCallInput, make_tool_call_state};

/// A plan step's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpPlanStepStatus {
    /// Not started.
    Pending,
    /// Being worked on.
    InProgress,
    /// Done.
    Completed,
    /// Dropped.
    Cancelled,
}

impl AcpPlanStepStatus {
    /// The wire string upstream uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "inProgress",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
        }
    }

    fn normalize(raw: Option<&str>) -> Self {
        match raw {
            Some("completed") => Self::Completed,
            Some("cancelled") => Self::Cancelled,
            Some("in_progress" | "inProgress") => Self::InProgress,
            _ => Self::Pending,
        }
    }
}

/// A step of a plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpPlanStep {
    /// What the step does, or `Step <n>` for a blank one.
    pub step: String,
    /// Its status.
    pub status: AcpPlanStepStatus,
}

/// A plan as an agent replaced or removed it (`AcpPlanUpdate`). `native_plan_id` is `legacy` for
/// the single plan of ACP v1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcpPlanUpdate {
    /// A list of steps.
    Items {
        native_plan_id: String,
        /// `None` when absent, `Some(None)` when null.
        explanation: Option<Option<String>>,
        plan: Vec<AcpPlanStep>,
    },
    /// A markdown plan.
    Markdown {
        native_plan_id: String,
        markdown: String,
    },
    /// A plan in a file.
    File { native_plan_id: String, uri: String },
    /// A plan of a type this client does not know.
    Unknown {
        native_plan_id: String,
        content_type: String,
    },
    /// The plan was removed.
    Removed { native_plan_id: String },
}

/// What a session notification means (`AcpParsedSessionEvent`). `raw_payload` is the
/// notification as it is kept, with tool call output bounded.
#[derive(Clone, Debug, PartialEq)]
pub enum AcpParsedSessionEvent {
    /// The session's mode changed.
    ModeChanged { mode_id: String },
    /// The agent's slash commands changed; each an ACP `AvailableCommand`.
    AvailableCommandsUpdated {
        available_commands: Vec<Value>,
        raw_payload: Value,
    },
    /// The session's config options changed; each an ACP `SessionConfigOption`.
    ConfigOptionsUpdated {
        config_options: Vec<Value>,
        raw_payload: Value,
    },
    /// An assistant message started.
    AssistantItemStarted { item_id: String },
    /// An assistant message ended.
    AssistantItemCompleted { item_id: String },
    /// A plan changed.
    PlanUpdated {
        payload: AcpPlanUpdate,
        raw_payload: Value,
    },
    /// A tool call started or changed.
    ToolCallUpdated {
        tool_call: AcpToolCallState,
        raw_payload: Value,
    },
    /// Assistant text arrived.
    ContentDelta {
        item_id: Option<String>,
        message_id: Option<String>,
        text: String,
        raw_payload: Value,
    },
    /// The complete assistant text replaces any deltas for this item.
    ContentCompleted {
        item_id: Option<String>,
        message_id: Option<String>,
        text: String,
        raw_payload: Value,
    },
    /// Reasoning text arrived.
    ThoughtDelta { text: String, raw_payload: Value },
    /// The complete reasoning text replaces the streamed text for this message.
    ThoughtCompleted {
        message_id: Option<String>,
        text: String,
        raw_payload: Value,
    },
    /// Context usage changed: a `ThreadTokenUsageSnapshot` with `usedTokens`, and `maxTokens` and
    /// `cost` when known.
    UsageUpdated {
        usage: Map<String, Value>,
        raw_payload: Value,
    },
    /// The native session's title or update time changed: a
    /// `OrchestrationV2ProviderThreadNativeMetadata`, null clearing a field.
    SessionInfoUpdated {
        metadata: Map<String, Value>,
        raw_payload: Value,
    },
    /// The agent sent a notice.
    NoticeReceived {
        severity: String,
        title: String,
        description: Option<String>,
        raw_payload: Value,
    },
    /// An update of a kind this client does not know.
    UnknownUpdate {
        update_type: String,
        raw_payload: Value,
    },
}

/// The events of one notification, and the mode it set (`parseSessionUpdateEvent`'s result).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParsedSessionUpdate {
    /// The mode the notification set; possibly empty for a blank `current_mode_update`.
    pub mode_id: Option<String>,
    /// What it means.
    pub events: Vec<AcpParsedSessionEvent>,
}

/// The terminals a tool call notification embeds, captured before their content is replaced with
/// text so their commands can be recovered later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedTerminalIds {
    /// The tool call.
    pub tool_call_id: String,
    /// Its terminals, in order.
    pub terminal_ids: Vec<String>,
}

fn is_tool_call_update(update: &Value) -> bool {
    matches!(
        update.get("sessionUpdate").and_then(Value::as_str),
        Some("tool_call" | "tool_call_update")
    )
}

/// The terminals a `tool_call` or `tool_call_update` notification embeds
/// (`embeddedTerminalIdsFromSessionUpdate`); `None` when there are none.
pub fn embedded_terminal_ids_from_session_update(
    notification: &Value,
) -> Option<EmbeddedTerminalIds> {
    let update = notification.get("update")?;
    if !is_tool_call_update(update) {
        return None;
    }
    let terminal_ids: Vec<String> = update
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("terminal"))
        .filter_map(|entry| entry.get("terminalId").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    (!terminal_ids.is_empty()).then(|| EmbeddedTerminalIds {
        tool_call_id: str_field(Some(update), "toolCallId")
            .unwrap_or("")
            .to_owned(),
        terminal_ids,
    })
}

/// The notification with the tool call's bounded content and raw output in place of what was
/// sent, so the persisted payload does not bypass the output limits.
fn bound_tool_call_raw_payload(
    params: &Value,
    update: &Value,
    tool_call: &AcpToolCallState,
) -> Value {
    // Content is always rebuilt when sent as an array; raw output only when a field was cut.
    let content_bounded = update.get("content").is_some_and(Value::is_array);
    let raw_output_bounded = update.get("rawOutput").is_some_and(|raw| {
        tool_call
            .data
            .get("rawOutput")
            .is_some_and(|bounded| bounded != raw)
    });
    if !content_bounded && !raw_output_bounded {
        return params.clone();
    }
    let mut bounded_update = update.as_object().cloned().unwrap_or_default();
    let fields = [
        ("content", content_bounded),
        ("rawOutput", raw_output_bounded),
    ];
    for (key, bounded) in fields {
        if bounded {
            let value = tool_call.data.get(key).cloned().unwrap_or(Value::Null);
            bounded_update.insert(key.to_owned(), value);
        }
    }
    let mut out = params.as_object().cloned().unwrap_or_default();
    out.insert("update".to_owned(), Value::Object(bounded_update));
    Value::Object(out)
}

fn plan_step(content: &str, index: usize, status: Option<&str>) -> AcpPlanStep {
    let trimmed = js_trim(content);
    AcpPlanStep {
        step: if trimmed.is_empty() {
            format!("Step {}", index + 1)
        } else {
            trimmed.to_owned()
        },
        status: AcpPlanStepStatus::normalize(status),
    }
}

fn plan_update(update: &Value) -> Option<AcpPlanUpdate> {
    let plan = update.get("plan")?;
    let native_plan_id = js_trim(str_field(Some(plan), "planId").unwrap_or("")).to_owned();
    if native_plan_id.is_empty() {
        return None;
    }
    let plan_type = str_field(Some(plan), "type").unwrap_or("");
    Some(
        match (
            plan_type,
            plan.get("entries"),
            plan.get("content"),
            plan.get("uri"),
        ) {
            ("items", Some(Value::Array(entries)), _, _) => AcpPlanUpdate::Items {
                native_plan_id,
                explanation: None,
                plan: entries
                    .iter()
                    .enumerate()
                    .filter_map(|(index, entry)| {
                        let content = entry.as_object()?.get("content")?.as_str()?;
                        let status = entry
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("pending");
                        Some(plan_step(content, index, Some(status)))
                    })
                    .collect(),
            },
            ("markdown", _, Some(Value::String(markdown)), _) => AcpPlanUpdate::Markdown {
                native_plan_id,
                markdown: markdown.clone(),
            },
            ("file", _, _, Some(Value::String(uri))) => AcpPlanUpdate::File {
                native_plan_id,
                uri: uri.clone(),
            },
            _ => AcpPlanUpdate::Unknown {
                native_plan_id,
                content_type: plan_type.to_owned(),
            },
        },
    )
}

fn compaction_tool_call(
    update: &Value,
    status: &str,
    raw_output: Option<&Value>,
) -> Option<AcpToolCallState> {
    let tool_call_id = format!(
        "acp-compaction:{}",
        str_field(Some(update), "compactionId").unwrap_or("")
    );
    let title = Value::String("Compact context".to_owned());
    let kind = Value::String("think".to_owned());
    let status = Value::String(status.to_owned());
    make_tool_call_state(
        ToolCallInput {
            tool_call_id: &tool_call_id,
            title: Some(&title),
            kind: Some(&kind),
            status: Some(&status),
            raw_output,
            meta: update.get("_meta"),
            ..ToolCallInput::default()
        },
        None,
    )
}

fn content_texts(contents: Option<&Value>) -> impl Iterator<Item = String> + '_ {
    contents
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(acp_content_block_display_text)
        .filter(|text| !text.is_empty())
}

/// What a session notification means (`parseSessionUpdateEvent`). `params` is the notification's
/// params as sent.
pub fn parse_session_update_event(params: &Value) -> ParsedSessionUpdate {
    let update = params.get("update").unwrap_or(&Value::Null);
    let mut events = Vec::new();
    let mut mode_id = None;
    let raw_payload = || params.clone();
    match str_field(Some(update), "sessionUpdate").unwrap_or("") {
        "config_option_update" => {
            let config_options = update
                .get("configOptions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if let Some(modes) = parse_session_mode_state_parts(None, Some(&config_options)) {
                events.push(AcpParsedSessionEvent::ModeChanged {
                    mode_id: modes.current_mode_id.clone(),
                });
                mode_id = Some(modes.current_mode_id);
            }
            events.push(AcpParsedSessionEvent::ConfigOptionsUpdated {
                config_options,
                raw_payload: raw_payload(),
            });
        }
        "available_commands_update" => {
            events.push(AcpParsedSessionEvent::AvailableCommandsUpdated {
                available_commands: update
                    .get("availableCommands")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                raw_payload: raw_payload(),
            });
        }
        "current_mode_update" => {
            let id = js_trim(str_field(Some(update), "currentModeId").unwrap_or("")).to_owned();
            if !id.is_empty() {
                events.push(AcpParsedSessionEvent::ModeChanged {
                    mode_id: id.clone(),
                });
            }
            mode_id = Some(id);
        }
        "plan" => {
            let plan = update
                .get("entries")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(index, entry)| {
                    plan_step(
                        str_field(Some(entry), "content").unwrap_or(""),
                        index,
                        str_field(Some(entry), "status"),
                    )
                })
                .collect();
            events.push(AcpParsedSessionEvent::PlanUpdated {
                payload: AcpPlanUpdate::Items {
                    native_plan_id: "legacy".to_owned(),
                    explanation: None,
                    plan,
                },
                raw_payload: raw_payload(),
            });
        }
        "plan_update" => {
            if let Some(payload) = plan_update(update) {
                events.push(AcpParsedSessionEvent::PlanUpdated {
                    payload,
                    raw_payload: raw_payload(),
                });
            }
        }
        "plan_removed" => {
            let native_plan_id = js_trim(str_field(Some(update), "planId").unwrap_or(""));
            if !native_plan_id.is_empty() {
                events.push(AcpParsedSessionEvent::PlanUpdated {
                    payload: AcpPlanUpdate::Removed {
                        native_plan_id: native_plan_id.to_owned(),
                    },
                    raw_payload: raw_payload(),
                });
            }
        }
        kind @ ("tool_call" | "tool_call_update") => {
            let fallback = (kind == "tool_call").then_some(AcpToolCallStatus::Pending);
            if let Some(tool_call) =
                make_tool_call_state(ToolCallInput::of_update(update), fallback)
            {
                let raw_payload = bound_tool_call_raw_payload(params, update, &tool_call);
                events.push(AcpParsedSessionEvent::ToolCallUpdated {
                    tool_call,
                    raw_payload,
                });
            }
        }
        kind @ ("agent_message" | "agent_thought") => {
            if let Some(content) = update["content"].as_array() {
                let text = joined_display_text(content);
                let message_id = str_field(Some(update), "messageId")
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned);
                events.push(if kind == "agent_message" {
                    AcpParsedSessionEvent::ContentCompleted {
                        item_id: None,
                        message_id,
                        text,
                        raw_payload: raw_payload(),
                    }
                } else {
                    AcpParsedSessionEvent::ThoughtCompleted {
                        message_id,
                        text,
                        raw_payload: raw_payload(),
                    }
                });
            }
        }
        "agent_message_chunk" => {
            let text = update
                .get("content")
                .and_then(acp_content_block_display_text);
            if let Some(text) = text.filter(|text| !text.is_empty()) {
                events.push(AcpParsedSessionEvent::ContentDelta {
                    item_id: None,
                    message_id: str_field(Some(update), "messageId")
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned),
                    text,
                    raw_payload: raw_payload(),
                });
            }
        }
        "agent_thought_chunk" => {
            let content = update.get("content");
            if str_field(content, "type") == Some("text")
                && let Some(text) = str_field(content, "text").filter(|text| !text.is_empty())
            {
                events.push(AcpParsedSessionEvent::ThoughtDelta {
                    text: text.to_owned(),
                    raw_payload: raw_payload(),
                });
            }
        }
        "compaction_update" => {
            let summary = content_texts(update.get("summary"))
                .collect::<Vec<_>>()
                .join("\n");
            let status = match str_field(Some(update), "status") {
                Some("completed") => "completed",
                Some("failed" | "cancelled") => "failed",
                _ => "inProgress",
            };
            let raw_output = update.get("summary").map(|_| {
                if summary.is_empty() {
                    Value::Null
                } else {
                    Value::String(summary)
                }
            });
            if let Some(mut tool_call) = compaction_tool_call(update, status, raw_output.as_ref()) {
                // Summary and error are independent patches; null clears only its own field.
                if let Some(error) = update.get("error") {
                    tool_call
                        .data
                        .insert("compactionError".to_owned(), error.clone());
                }
                events.push(AcpParsedSessionEvent::ToolCallUpdated {
                    tool_call,
                    raw_payload: raw_payload(),
                });
            }
        }
        "compaction_summary_chunk" => {
            let text = update
                .get("content")
                .and_then(acp_content_block_display_text)
                .map(Value::String);
            if let Some(tool_call) = compaction_tool_call(update, "inProgress", text.as_ref()) {
                events.push(AcpParsedSessionEvent::ToolCallUpdated {
                    tool_call,
                    raw_payload: raw_payload(),
                });
            }
        }
        "usage_update" => {
            let cost = update.get("cost").filter(|cost| cost.is_object());
            let currency = cost.map(|cost| {
                js_prefix(js_trim(str_field(Some(cost), "currency").unwrap_or("")), 32)
            });
            let mut usage = Map::new();
            usage.insert(
                "usedTokens".to_owned(),
                update.get("used").cloned().unwrap_or(Value::Null),
            );
            if let Some(size) = update.get("size")
                && size.as_f64().is_some_and(|size| size > 0.0)
            {
                usage.insert("maxTokens".to_owned(), size.clone());
            }
            if let (Some(cost), Some(currency)) = (cost, currency.filter(|c| !c.is_empty())) {
                let mut usage_cost = Map::new();
                if let Some(amount) = cost.get("amount") {
                    usage_cost.insert("amount".to_owned(), amount.clone());
                }
                usage_cost.insert("currency".to_owned(), Value::String(currency));
                usage.insert("cost".to_owned(), Value::Object(usage_cost));
            }
            events.push(AcpParsedSessionEvent::UsageUpdated {
                usage,
                raw_payload: raw_payload(),
            });
        }
        "session_info_update" => {
            let mut metadata = Map::new();
            for (key, max) in [("title", 1_024), ("updatedAt", 128)] {
                match update.get(key) {
                    Some(Value::Null) => {
                        metadata.insert(key.to_owned(), Value::Null);
                    }
                    Some(Value::String(value)) => {
                        let value = js_prefix(js_trim(value), max);
                        if !value.is_empty() {
                            metadata.insert(key.to_owned(), Value::String(value));
                        }
                    }
                    _ => {}
                }
            }
            events.push(AcpParsedSessionEvent::SessionInfoUpdated {
                metadata,
                raw_payload: raw_payload(),
            });
        }
        "notice" => {
            let title = js_prefix(
                js_trim(str_field(Some(update), "title").unwrap_or("")),
                1_024,
            );
            let description = str_field(Some(update), "description")
                .map(|description| js_prefix(js_trim(description), 4_096))
                .filter(|description| !description.is_empty());
            if !title.is_empty() {
                let severity = bounded_trimmed(str_field(Some(update), "severity"), 64);
                events.push(AcpParsedSessionEvent::NoticeReceived {
                    severity: if severity.is_empty() {
                        "info".to_owned()
                    } else {
                        severity
                    },
                    title,
                    description,
                    raw_payload: raw_payload(),
                });
            }
        }
        "_tern_unknown" => {
            let update_type =
                bounded_trimmed(str_field(Some(update), "originalSessionUpdate"), 128);
            events.push(AcpParsedSessionEvent::UnknownUpdate {
                update_type: if update_type.is_empty() {
                    "unknown".to_owned()
                } else {
                    update_type
                },
                raw_payload: raw_payload(),
            });
        }
        _ => {}
    }
    ParsedSessionUpdate { mode_id, events }
}

#[cfg(test)]
mod tests;
