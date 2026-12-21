//! Turn notifications translated to the shared provider events. The caller
//! feeds a turn's frames in stdio order and owns the projection until settlement.

use std::collections::HashMap;

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tern_server_provider::event::TurnTerminal;
use tern_server_provider::{ProviderEvent, ids};

use crate::Event;
use crate::failure::Reported;
use crate::methods::{NativeTurn, TurnStart, TurnStarted};
use crate::{Error, Session};

mod failures;
mod requests;
mod tools;

const DRIVER: &str = "codex";

impl Session {
    pub async fn start_turn(&self, input: TurnStart) -> Result<TurnStarted, Error> {
        self.client().call(input).await
    }
}

/// Why an MCP server failed to start, as far as the notice needs to tell the user what to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum McpStartupFailure {
    /// The server wants an OAuth sign-in.
    SignIn,
    /// A server the ChatGPT desktop app provides (its Computer Use plugin), whose program went
    /// away with the app: Codex keeps starting it from `config.toml` or the plugin cache.
    MissingDesktopApp,
    /// The server's command names a program that isn't there.
    MissingProgram,
    Other,
}

/// Servers the ChatGPT desktop app's Computer Use plugin adds. Their commands live inside the
/// app bundle (`ChatGPT.app/Contents/Resources/cua_node`, `Codex Computer Use.app`).
const DESKTOP_APP_SERVERS: &[&str] = &["node_repl", "cua_repl", "computer-use"];
const DESKTOP_APP_PATHS: &[&str] = &["chatgpt.app", "codex computer use.app", "cua_node"];

impl McpStartupFailure {
    /// The kind as the notice's `mcpStartup` names it, which tern keeps to let the user hide a
    /// server's notices of one kind.
    fn key(self) -> &'static str {
        match self {
            Self::SignIn => "signIn",
            Self::MissingDesktopApp => "missingDesktopApp",
            Self::MissingProgram => "missingProgram",
            Self::Other => "other",
        }
    }

    /// Classifies an `mcpServer/startupStatus/updated` failure. The error text is only read here,
    /// never kept, because a provider error can carry credentials.
    pub(crate) fn classify(params: &Value) -> Self {
        let error = params["error"].as_str().unwrap_or_default();
        if params["failureReason"] == "reauthenticationRequired" || error.contains("mcp login") {
            return Self::SignIn;
        }
        let error = error.to_lowercase();
        let missing = ["no such file or directory", "os error 2)", "enoent"]
            .iter()
            .any(|sign| error.contains(sign));
        if !missing {
            return Self::Other;
        }
        let desktop = params["name"]
            .as_str()
            .is_some_and(|name| DESKTOP_APP_SERVERS.contains(&name))
            || DESKTOP_APP_PATHS.iter().any(|path| error.contains(path));
        if desktop {
            Self::MissingDesktopApp
        } else {
            Self::MissingProgram
        }
    }
}

pub struct TurnContext {
    pub native_thread_id: String,
    pub thread_id: String,
    pub run_id: String,
    pub run_attempt_id: String,
    pub root_node_id: String,
    pub provider_thread_id: String,
    pub run_ordinal: u64,
    pub provider_turn_ordinal: u64,
    pub access: Access,
}

/// How far the turn's runtime policy lets the adapter answer Codex without asking a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// A person answers every request.
    Asks,
    Full,
    /// Full access with an approval or sandbox policy of its own, which decides about commands.
    FullWithOwnPolicy,
}

impl Access {
    pub(crate) fn of(policy: &Value) -> Self {
        if policy["runtimeMode"] != "full-access" {
            Self::Asks
        } else if policy.get("approvalPolicy").is_some() || policy.get("sandboxPolicy").is_some() {
            Self::FullWithOwnPolicy
        } else {
            Self::Full
        }
    }
}

pub struct Turn {
    context: TurnContext,
    native_id: String,
    provider_turn_id: String,
    started_at: Option<String>,
    terminal: bool,
    items: HashMap<String, Item>,
    plan_ids: HashMap<String, String>,
    /// The last error Codex said it would not retry.
    noticed: Option<Reported>,
    retry: Option<failures::Retry>,
    recovered_retries: u64,
}

#[derive(Clone)]
struct Item {
    ordinal: u64,
    started_at: String,
    text: String,
    complete: bool,
    phase: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Delta {
    item_id: String,
    delta: String,
    #[serde(default)]
    summary_index: usize,
    #[serde(default)]
    content_index: usize,
}

impl Turn {
    pub fn new(context: TurnContext, native: &NativeTurn) -> Self {
        let native_id = native.id.clone();
        Self {
            context,
            provider_turn_id: ids::provider_turn(DRIVER, &native_id),
            native_id,
            started_at: wire_time(native.started_at),
            terminal: false,
            items: HashMap::new(),
            plan_ids: HashMap::new(),
            noticed: None,
            retry: None,
            recovered_retries: 0,
        }
    }

    pub fn handle(&mut self, event: Event, now: Timestamp) -> Vec<ProviderEvent> {
        let Event::Notification { method, params } = event else {
            return Vec::new();
        };
        if params["threadId"] != self.context.native_thread_id {
            return Vec::new();
        }
        let mut recovered = None;
        if params["turnId"] == self.native_id {
            let now = format!("{now:.3}");
            if !self.terminal && answers(&method, &params) {
                recovered = self.retry_recovered(&now);
            }
            if let Some(events) = self.handle_tool(&method, &params, &now) {
                return recovered.into_iter().chain(events).collect();
            }
        }
        if self.terminal {
            return Vec::new();
        }
        if matches!(method.as_str(), "turn/started" | "turn/completed") {
            let Ok(native) = serde_json::from_value::<NativeTurn>(params["turn"].clone()) else {
                return Vec::new();
            };
            return self.update_turn(native, now, method == "turn/completed");
        }
        if params["turnId"] != self.native_id {
            return Vec::new();
        }
        let now = format!("{now:.3}");
        let events = match method.as_str() {
            "error" => self.error_notice(&params, &now),
            "item/agentMessage/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta"
            | "item/plan/delta" => self.delta(&method, params, &now),
            "item/started" | "item/completed" if params["item"]["type"] == "contextCompaction" => {
                self.compaction_item(&params["item"], method == "item/completed", &now)
            }
            "item/started" => {
                if let Some(id) = params["item"]["id"].as_str() {
                    let item = self.item(id, &now);
                    item.phase = params["item"]["phase"].as_str().map(str::to_owned);
                }
                Vec::new()
            }
            "item/completed" => self.complete_item(&params["item"], &now),
            "turn/plan/updated" => self.plan(&params, &now),
            _ => Vec::new(),
        };
        recovered.into_iter().chain(events).collect()
    }

    pub(crate) fn mcp_startup_notice(
        &mut self,
        server: &str,
        failure: McpStartupFailure,
        now: Timestamp,
    ) -> ProviderEvent {
        let now = format!("{now:.3}");
        let id = format!("mcp-startup-failed:{}:{server}", self.provider_turn_id);
        let item = self.item(&id, &now);
        item.complete = true;
        let item = item.clone();
        let title = format!("MCP server {server} failed to start");
        let mut row = self.turn_item(&id, &id, "system_notice", &item, &now);
        row["nodeId"] = json!(self.context.root_node_id);
        row["nativeItemRef"]["strength"] = json!("weak");
        row["title"] = json!(title);
        row["message"] = json!(match failure {
            McpStartupFailure::SignIn => format!("The {server} MCP server needs you to sign in."),
            McpStartupFailure::MissingDesktopApp => format!(
                "The {server} MCP server comes with the ChatGPT desktop app, and its program isn't installed here. Install the ChatGPT app, or turn off the server or the plugin that adds it in the Codex config."
            ),
            McpStartupFailure::MissingProgram => format!(
                "Codex couldn't find the program for the {server} MCP server. Check its command in the Codex config, or turn the server off."
            ),
            McpStartupFailure::Other => format!("{title}."),
        });
        if failure == McpStartupFailure::SignIn {
            row["mcpSignIn"] = json!({ "server": server });
        }
        row["mcpStartup"] = json!({ "server": server, "failure": failure.key() });
        ProviderEvent::TurnItemUpdated {
            driver: DRIVER.into(),
            turn_item: map(row),
            session_scoped: None,
        }
    }

    fn compaction_item(&mut self, row: &Value, done: bool, now: &str) -> Vec<ProviderEvent> {
        let Some(id) = row["id"].as_str() else {
            return Vec::new();
        };
        let item = self.item(id, now);
        if item.complete {
            return Vec::new();
        }
        item.complete = done;
        let item = item.clone();
        let mut projected = self.turn_item(id, id, "compaction", &item, now);
        projected["nodeId"] = json!(self.context.root_node_id);
        projected["driver"] = json!(DRIVER);
        projected["title"] = json!(if done {
            "Context compacted"
        } else {
            "Compacting context"
        });
        vec![ProviderEvent::TurnItemUpdated {
            driver: DRIVER.into(),
            turn_item: map(projected),
            session_scoped: None,
        }]
    }

    fn update_turn(
        &mut self,
        native: NativeTurn,
        now: Timestamp,
        completed: bool,
    ) -> Vec<ProviderEvent> {
        if native.id != self.native_id {
            return Vec::new();
        }
        let status = match native.status.as_str() {
            "completed" => "completed",
            "failed" => "failed",
            "interrupted" => "interrupted",
            "inProgress" if !completed => "running",
            _ => return Vec::new(),
        };
        if self.started_at.is_none() {
            self.started_at = wire_time(native.started_at);
        }
        let stopped = completed
            .then(|| wire_time(native.completed_at).unwrap_or_else(|| format!("{now:.3}")));
        let mut events = vec![ProviderEvent::ProviderTurnUpdated {
            driver: DRIVER.to_owned(),
            thread_id: Some(self.context.thread_id.clone()),
            provider_turn: map(json!({
                "id": self.provider_turn_id, "providerThreadId": self.context.provider_thread_id,
                "nodeId": self.context.root_node_id, "runAttemptId": self.context.run_attempt_id,
                "nativeTurnRef": native_ref(&self.native_id),
                "ordinal": self.context.provider_turn_ordinal, "status": status,
                "startedAt": self.started_at, "completedAt": stopped,
                "turnTokenUsage": { "usageScope": "main_agent", "hasSubagents": false, "usageStatus": "unavailable" },
            })),
            retained_runtime_request_ids: None,
        }];
        if completed {
            self.terminal = true;
            let ended_at = stopped.unwrap_or_default();
            let failed = if status == "failed" {
                self.failed(native.error.as_ref().unwrap_or(&Value::Null), &ended_at)
            } else {
                events.extend(self.retry_stopped(status, &ended_at));
                failures::Failed::default()
            };
            events.push(ProviderEvent::TurnTerminal(Box::new(TurnTerminal {
                driver: DRIVER.to_owned(),
                provider_thread_id: self.context.provider_thread_id.clone(),
                provider_turn_id: self.provider_turn_id.clone(),
                run_ordinal: self.context.run_ordinal,
                status: status.to_owned(),
                failure: failed.failure,
                failure_item_ordinal: failed.item_ordinal,
                failure_item_id: failed.item_id,
                retry: failed.retry,
                retry_started_at: failed.retry_started_at,
                reason: None,
                thread_disposition: "reusable".to_owned(),
                prompt_dropped: None,
                child_turns_continue: None,
                retained_runtime_request_ids: None,
            })));
        }
        events
    }

    fn item(&mut self, id: &str, now: &str) -> &mut Item {
        let ordinal = self.context.provider_turn_ordinal * 100 + self.items.len() as u64 + 1;
        self.items.entry(id.to_owned()).or_insert_with(|| Item {
            ordinal,
            started_at: now.to_owned(),
            text: String::new(),
            complete: false,
            phase: None,
        })
    }

    fn delta(&mut self, method: &str, params: Value, now: &str) -> Vec<ProviderEvent> {
        let Ok(delta) = serde_json::from_value::<Delta>(params) else {
            return Vec::new();
        };
        if delta.delta.is_empty() {
            return Vec::new();
        }
        let (key, kind) = match method {
            "item/reasoning/summaryTextDelta" => (
                self.reasoning_key(&delta.item_id, "summary", delta.summary_index),
                "reasoning",
            ),
            "item/reasoning/textDelta" => (
                self.reasoning_key(&delta.item_id, "content", delta.content_index),
                "reasoning",
            ),
            "item/plan/delta" => (delta.item_id.clone(), "proposed_plan"),
            _ => (delta.item_id.clone(), "assistant_message"),
        };
        let item = self.item(&key, now);
        if item.complete {
            return Vec::new();
        }
        item.text.push_str(&delta.delta);
        let item = item.clone();
        self.text_events(&key, &delta.item_id, kind, &item, now)
    }

    fn complete_item(&mut self, value: &Value, now: &str) -> Vec<ProviderEvent> {
        let Some(native_id) = value["id"].as_str() else {
            return Vec::new();
        };
        if value["type"] == "reasoning" {
            let mut events = Vec::new();
            for stream in ["summary", "content"] {
                if let Some(parts) = value[stream].as_array() {
                    for (index, text) in parts.iter().enumerate() {
                        let key = self.reasoning_key(native_id, stream, index);
                        if let Some(text) = text.as_str().filter(|text| !text.is_empty()) {
                            events.extend(self.complete_text(
                                &key,
                                native_id,
                                "reasoning",
                                text,
                                None,
                                now,
                            ));
                        }
                    }
                }
            }
            return events;
        }
        if let Some(events) = self.async_question(value, native_id, now) {
            return events;
        }
        let kind = match value["type"].as_str() {
            Some("agentMessage") => "assistant_message",
            Some("plan") => "proposed_plan",
            _ => return Vec::new(),
        };
        let text = value["text"].as_str().unwrap_or("");
        self.complete_text(
            native_id,
            native_id,
            kind,
            text,
            value["phase"].as_str(),
            now,
        )
    }

    fn complete_text(
        &mut self,
        key: &str,
        native_id: &str,
        kind: &str,
        text: &str,
        phase: Option<&str>,
        now: &str,
    ) -> Vec<ProviderEvent> {
        let item = self.item(key, now);
        if item.complete {
            return Vec::new();
        }
        item.complete = true;
        item.text = text.to_owned();
        if let Some(phase) = phase {
            item.phase = Some(phase.to_owned());
        }
        let item = item.clone();
        self.text_events(key, native_id, kind, &item, now)
    }

    fn reasoning_key(&self, id: &str, stream: &str, index: usize) -> String {
        json!([self.native_id, id, stream, index]).to_string()
    }

    fn plan(&mut self, params: &Value, now: &str) -> Vec<ProviderEvent> {
        let Some(steps) = params["plan"].as_array() else {
            return Vec::new();
        };
        let steps = steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let index = index + 1;
                let status = match step["status"].as_str() {
                    Some("completed") => "completed",
                    Some("inProgress") => "running",
                    _ => "pending",
                };
                let text = step["step"]
                    .as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map_or_else(|| format!("Step {index}"), str::to_owned);
                json!({"id": format!("step-{index}"), "text": text, "status": status})
            })
            .collect::<Vec<_>>();
        let id = format!("turn-plan:{}", self.native_id);
        let position = self.item(&id, now);
        position.complete = true;
        let position = position.clone();
        let plan_id = self.plan_id(&id);
        let node = self.node(&id, &id, "todo_list", &position, now);
        let mut item = self.turn_item(&id, &id, "todo_list", &position, now);
        item["planId"] = json!(plan_id);
        item["steps"] = json!(steps);
        let mut plan = json!({
            "id": plan_id, "threadId": self.context.thread_id, "runId": self.context.run_id,
            "nodeId": node["id"], "kind": "todo_list", "status": "active", "steps": steps,
        });
        if let Some(explanation) = params["explanation"]
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            item["explanation"] = json!(explanation);
            plan["explanation"] = json!(explanation);
        }
        vec![
            ProviderEvent::NodeUpdated {
                driver: DRIVER.to_owned(),
                node: map(node),
            },
            ProviderEvent::PlanUpdated {
                driver: DRIVER.to_owned(),
                plan: map(plan),
            },
            ProviderEvent::TurnItemUpdated {
                driver: DRIVER.to_owned(),
                turn_item: map(item),
                session_scoped: None,
            },
        ]
    }

    fn plan_id(&mut self, native_id: &str) -> String {
        self.plan_ids
            .entry(native_id.to_owned())
            .or_insert_with(|| {
                ids::allocate_plan(&self.context.thread_id, DRIVER, Some(&self.context.run_id))
            })
            .clone()
    }

    fn text_events(
        &mut self,
        key: &str,
        id: &str,
        kind: &str,
        item: &Item,
        now: &str,
    ) -> Vec<ProviderEvent> {
        let node_kind = if kind == "proposed_plan" {
            "plan"
        } else {
            kind
        };
        let node = self.node(key, id, node_kind, item, now);
        let mut row = self.turn_item(key, id, kind, item, now);
        let mut events = vec![ProviderEvent::NodeUpdated {
            driver: DRIVER.to_owned(),
            node: map(node.clone()),
        }];
        if kind == "assistant_message" {
            if let Some(phase) = &item.phase {
                row["phase"] = json!(phase);
            }
            let message_id = ids::provider_item_message(DRIVER, key);
            row["messageId"] = json!(message_id);
            events.push(ProviderEvent::MessageUpdated {
                driver: DRIVER.to_owned(),
                message: map(json!({
                    "createdBy": "agent", "creationSource": "provider", "id": message_id,
                    "threadId": self.context.thread_id, "runId": self.context.run_id,
                    "nodeId": node["id"], "role": "assistant", "text": item.text,
                    "attachments": [], "streaming": !item.complete, "createdAt": item.started_at, "updatedAt": now,
                })),
            });
        }
        if kind == "proposed_plan" {
            let plan_id = self.plan_id(id);
            row["planId"] = json!(plan_id);
            row["markdown"] = json!(item.text);
            events.push(ProviderEvent::PlanUpdated {
                driver: DRIVER.to_owned(),
                plan: map(json!({
                    "id": plan_id, "threadId": self.context.thread_id, "runId": self.context.run_id,
                    "nodeId": node["id"], "kind": "proposed_plan", "status": "active",
                    "markdown": item.text,
                })),
            });
        } else {
            row["text"] = json!(item.text);
        }
        row["streaming"] = json!(!item.complete);
        events.push(ProviderEvent::TurnItemUpdated {
            driver: DRIVER.to_owned(),
            turn_item: map(row),
            session_scoped: None,
        });
        events
    }

    fn node(&self, key: &str, id: &str, kind: &str, item: &Item, now: &str) -> Value {
        json!({
            "id": ids::provider_item_node(DRIVER, key), "threadId": self.context.thread_id,
            "runId": self.context.run_id, "parentNodeId": self.context.root_node_id,
            "rootNodeId": self.context.root_node_id, "kind": kind,
            "status": if item.complete { "completed" } else { "running" }, "countsForRun": false,
            "providerThreadId": self.context.provider_thread_id, "providerTurnId": self.provider_turn_id,
            "nativeItemRef": native_ref(id), "runtimeRequestId": null, "checkpointScopeId": null,
            "startedAt": item.started_at, "completedAt": item.complete.then_some(now),
        })
    }

    fn turn_item(&self, key: &str, id: &str, kind: &str, item: &Item, now: &str) -> Value {
        json!({
            "id": ids::provider_item(DRIVER, key), "threadId": self.context.thread_id,
            "runId": self.context.run_id, "nodeId": ids::provider_item_node(DRIVER, key),
            "providerThreadId": self.context.provider_thread_id, "providerTurnId": self.provider_turn_id,
            "nativeItemRef": native_ref(id), "parentItemId": null, "ordinal": item.ordinal,
            "status": if item.complete { "completed" } else { "running" },
            "title": null, "startedAt": item.started_at, "completedAt": item.complete.then_some(now),
            "updatedAt": now, "type": kind,
        })
    }
}

/// Whether a notification proves the model answered. An item that only completes can be local, and
/// arrives while Codex still retries.
fn answers(method: &str, params: &Value) -> bool {
    match method {
        "item/agentMessage/delta"
        | "item/reasoning/summaryTextDelta"
        | "item/reasoning/textDelta"
        | "item/plan/delta" => params["delta"]
            .as_str()
            .is_some_and(|delta| !delta.is_empty()),
        "turn/plan/updated" => true,
        "item/started" => !matches!(
            params["item"]["type"].as_str(),
            None | Some("userMessage" | "contextCompaction" | "subAgentActivity")
        ),
        _ => false,
    }
}

fn native_ref(id: &str) -> Value {
    json!({"driver": DRIVER, "nativeId": id, "strength": "strong"})
}

fn wire_time(seconds: Option<i64>) -> Option<String> {
    Timestamp::from_second(seconds?)
        .ok()
        .map(|time| format!("{time:.3}"))
}

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("projection must be an object"),
    }
}

#[cfg(test)]
pub(crate) mod tests;
