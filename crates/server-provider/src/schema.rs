//! What the bridge's encoding does to the entities an adapter reports: it writes each with its
//! `OrchestrationV2*` schema (`Schema.toCodecJson`), so a struct's fields come out in the
//! schema's order and keys the schema does not declare are dropped. The Rust adapter builds its
//! entities as upstream's object literals do and puts them through these before it sends them, so
//! the server stores the rows the bridge would have sent.

use serde_json::{Map, Value};

/// `OrchestrationV2ProviderRef`.
const PROVIDER_REF: &[&str] = &["driver", "nativeId", "strength", "fingerprint", "ordinal"];

/// `OrchestrationV2TurnItemBaseFields`.
const TURN_ITEM_BASE: &[&str] = &[
    "deferredWork",
    "toolNonExecutionKind",
    "toolSurface",
    "toolIcon",
    "toolSource",
    "id",
    "threadId",
    "runId",
    "nodeId",
    "providerThreadId",
    "providerTurnId",
    "nativeItemRef",
    "parentItemId",
    "ordinal",
    "status",
    "title",
    "startedAt",
    "completedAt",
    "updatedAt",
];

/// The fields each turn item type adds after the base ones, `type` first.
fn turn_item_fields(kind: &str) -> &'static [&'static str] {
    match kind {
        "user_message" => &[
            "createdBy",
            "creationSource",
            "type",
            "messageId",
            "scheduledTaskId",
            "senderThreadId",
            "linkedSender",
            "idleCompaction",
            "workflowScript",
            "freshContext",
            "inputIntent",
            "text",
            "textOmitted",
            "context",
            "attachments",
            "modelSwitch",
        ],
        "assistant_message" => &[
            "type",
            "phase",
            "delivery",
            "messageId",
            "text",
            "textOmitted",
            "attachments",
            "streaming",
        ],
        "reasoning" => &["type", "text", "streaming"],
        "proposed_plan" => &["type", "planId", "markdown", "streaming"],
        "todo_list" => &["type", "planId", "steps", "explanation"],
        "user_input_request" => &[
            "type",
            "requestId",
            "questions",
            "questionAnswer",
            "responseMode",
        ],
        "file_change" => &[
            "type",
            "fileName",
            "additions",
            "deletions",
            "diffStr",
            "oldStr",
            "newStr",
            "changes",
        ],
        "command_execution" => &[
            "type",
            "input",
            "output",
            "outputOmitted",
            "outputIndicatesFailure",
            "exitCode",
            "monitor",
            "completionWake",
        ],
        "file_search" => &["type", "pattern", "results"],
        "web_search" => &["type", "patterns", "results"],
        "approval_request" => &[
            "type",
            "requestId",
            "requestKind",
            // tern's own field: the tool of its server the approval is for.
            "toolName",
            "prompt",
            "reason",
            "fullAccessOverride",
            "appName",
            "pushHooks",
            "options",
        ],
        "notification" => &["type", "source", "outcome", "summary", "detail"],
        "system_notice" => &["type", "message", "level", "mcpSignIn", "mcpStartup"],
        "error" => &["type", "failure", "retry"],
        "compaction" => &[
            "type",
            "driver",
            "summary",
            "beforeTokenCount",
            "afterTokenCount",
        ],
        "subagent" => &[
            "type",
            "subagentId",
            "origin",
            "driver",
            "providerInstanceId",
            "childThreadId",
            "remoteChild",
            "prompt",
            "progress",
            "result",
            "promptOmitted",
            "resultOmitted",
        ],
        "dynamic_tool" => &[
            "type",
            "toolName",
            "viewedImagePath",
            "input",
            "output",
            "outputOmitted",
        ],
        _ => &[],
    }
}

/// `OrchestrationV2ExecutionNode`.
const NODE: &[&str] = &[
    "id",
    "threadId",
    "runId",
    "parentNodeId",
    "rootNodeId",
    "kind",
    "status",
    "countsForRun",
    "providerThreadId",
    "providerTurnId",
    "nativeItemRef",
    "runtimeRequestId",
    "checkpointScopeId",
    "startedAt",
    "completedAt",
];

/// `OrchestrationV2ProviderThread`.
pub const PROVIDER_THREAD: &[&str] = &[
    "id",
    "driver",
    "providerInstanceId",
    "providerSessionId",
    "appThreadId",
    "ownerNodeId",
    "nativeThreadRef",
    "nativeConversationHeadRef",
    "status",
    "firstRunOrdinal",
    "lastRunOrdinal",
    "handoffIds",
    "forkedFrom",
    "pendingBackgroundTasks",
    "contextUsage",
    "nativeMetadata",
    "goal",
    "createdAt",
    "updatedAt",
];

/// `OrchestrationV2ProviderTurn`.
const PROVIDER_TURN: &[&str] = &[
    "id",
    "providerThreadId",
    "nodeId",
    "runAttemptId",
    "nativeTurnRef",
    "nativeThreadRef",
    "ordinal",
    "status",
    "startedAt",
    "completedAt",
    "tokenUsage",
    "turnTokenUsage",
    "model",
    "promptDropped",
];

/// `OrchestrationV2ProviderTurnTokenUsage`.
const PROVIDER_TURN_TOKEN_USAGE: &[&str] = &[
    "usedTokens",
    "maxTokens",
    "inputTokens",
    "cachedInputTokens",
    "outputTokens",
    "reasoningOutputTokens",
    "promptCacheTtlMs",
    "autoCompactThreshold",
    "promptCacheExpiresAt",
    "updatedAt",
];

/// `TurnTokenUsage`: its common fields, then the status and the counts.
const TURN_TOKEN_USAGE: &[&str] = &[
    "usageScope",
    "cachedInputTokens",
    "cacheCreationTokens",
    "reasoningTokens",
    "hasSubagents",
    "models",
    "localCommand",
    "otherUsage",
    "usageStatus",
    "inputTokens",
    "outputTokens",
];
const OTHER_USAGE: &[&str] = &["inputTokens", "outputTokens"];

/// `OrchestrationV2PlanStep`.
const PLAN_STEP: &[&str] = &["id", "text", "status", "durationAnchorAt", "durationMs"];

/// `OrchestrationV2UserInputQuestion`.
const QUESTION: &[&str] = &[
    "id",
    "header",
    "question",
    "options",
    "multiSelect",
    "allowCustomAnswer",
    "initialAnswer",
    "required",
];
const QUESTION_OPTION: &[&str] = &["label", "description", "value", "preview"];

/// `OrchestrationV2ProviderFailure`.
const FAILURE: &[&str] = &[
    "class",
    "message",
    "code",
    "retryable",
    "resetAt",
    "verificationUrl",
];

/// `ToolActivitySource`.
const TOOL_SOURCE: &[&str] = &["key", "name", "kind", "icon"];

/// `OrchestrationV2FileSearchResult`.
const FILE_SEARCH_RESULT: &[&str] = &["fileName", "line", "column", "preview"];

/// `OrchestrationV2WebSearchResult`.
const WEB_SEARCH_RESULT: &[&str] = &["title", "url", "snippet"];

/// `OrchestrationV2FileChangeDetail`.
const FILE_CHANGE_DETAIL: &[&str] = &["operation", "path", "oldPath", "fileType", "mimeType"];

/// `object`'s `keys`, in that order; other keys are dropped.
pub fn ordered(object: &Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|key| {
            object
                .get(*key)
                .map(|value| ((*key).to_owned(), value.clone()))
        })
        .collect()
}

fn ordered_value(value: &Value, keys: &[&str]) -> Value {
    match value {
        Value::Object(object) => Value::Object(ordered(object, keys)),
        other => other.clone(),
    }
}

fn ordered_each(value: &Value, keys: &[&str]) -> Value {
    match value {
        Value::Array(entries) => Value::Array(
            entries
                .iter()
                .map(|entry| ordered_value(entry, keys))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn reorder_field(out: &mut Map<String, Value>, key: &str, reorder: impl Fn(&Value) -> Value) {
    if let Some(value) = out.get_mut(key) {
        *value = reorder(value);
    }
}

/// A turn item as `OrchestrationV2TurnItem` encodes it.
pub fn turn_item(item: &Map<String, Value>) -> Map<String, Value> {
    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
    let keys: Vec<&str> = TURN_ITEM_BASE
        .iter()
        .chain(turn_item_fields(kind))
        .copied()
        .collect();
    let mut out = ordered(item, &keys);
    reorder_field(&mut out, "nativeItemRef", |value| {
        ordered_value(value, PROVIDER_REF)
    });
    reorder_field(&mut out, "toolSource", |value| {
        ordered_value(value, TOOL_SOURCE)
    });
    match kind {
        "todo_list" => reorder_field(&mut out, "steps", |value| ordered_each(value, PLAN_STEP)),
        "user_input_request" => reorder_field(&mut out, "questions", |value| match value {
            Value::Array(questions) => Value::Array(
                questions
                    .iter()
                    .map(|question| {
                        let mut question = ordered_value(question, QUESTION);
                        if let Some(options) = question.get_mut("options") {
                            *options = ordered_each(options, QUESTION_OPTION);
                        }
                        question
                    })
                    .collect(),
            ),
            other => other.clone(),
        }),
        "error" => reorder_field(&mut out, "failure", |value| ordered_value(value, FAILURE)),
        "file_search" => reorder_field(&mut out, "results", |value| {
            ordered_each(value, FILE_SEARCH_RESULT)
        }),
        "web_search" => reorder_field(&mut out, "results", |value| {
            ordered_each(value, WEB_SEARCH_RESULT)
        }),
        "file_change" => reorder_field(&mut out, "changes", |value| {
            ordered_each(value, FILE_CHANGE_DETAIL)
        }),
        _ => {}
    }
    out
}

/// A provider turn as `OrchestrationV2ProviderTurn` encodes it.
pub fn provider_turn(turn: &Map<String, Value>) -> Map<String, Value> {
    let mut out = ordered(turn, PROVIDER_TURN);
    for reference in ["nativeTurnRef", "nativeThreadRef"] {
        reorder_field(&mut out, reference, |value| {
            ordered_value(value, PROVIDER_REF)
        });
    }
    reorder_field(&mut out, "tokenUsage", |value| {
        ordered_value(value, PROVIDER_TURN_TOKEN_USAGE)
    });
    reorder_field(&mut out, "turnTokenUsage", |value| {
        let mut usage = ordered_value(value, TURN_TOKEN_USAGE);
        if let Some(other) = usage.get_mut("otherUsage") {
            *other = ordered_value(other, OTHER_USAGE);
        }
        usage
    });
    out
}

/// A node as `OrchestrationV2ExecutionNode` encodes it.
pub fn node(node: &Map<String, Value>) -> Map<String, Value> {
    let mut out = ordered(node, NODE);
    reorder_field(&mut out, "nativeItemRef", |value| {
        ordered_value(value, PROVIDER_REF)
    });
    out
}

/// `OrchestrationV2ProviderSession`.
const PROVIDER_SESSION: &[&str] = &[
    "id",
    "driver",
    "providerInstanceId",
    "status",
    "cwd",
    "model",
    "capabilities",
    "extensionStatuses",
    "startupPhase",
    "startupPhaseThreadId",
    // tern's own: since when the agent has not answered the turn under way.
    "silentSince",
    "createdAt",
    "updatedAt",
    "lastError",
];

/// `OrchestrationV2PendingBackgroundTask`; a subagent's adds its instance and child thread.
const PENDING_BACKGROUND_TASK: &[&str] = &[
    "command",
    "itemId",
    "sourceThreadId",
    "taskId",
    "description",
    "parentTaskId",
    "nativeItemId",
    "runId",
    "awaited",
    "kind",
    "providerInstanceId",
    "childThreadId",
];

/// A provider thread's background task as `OrchestrationV2PendingBackgroundTask` encodes it.
pub fn pending_background_task(task: &Value) -> Value {
    ordered_value(task, PENDING_BACKGROUND_TASK)
}

/// A provider session as `OrchestrationV2ProviderSession` encodes it.
pub fn provider_session(session: &Map<String, Value>) -> Map<String, Value> {
    ordered(session, PROVIDER_SESSION)
}

/// `OrchestrationV2PlanArtifact`.
const PLAN: &[&str] = &[
    "id",
    "threadId",
    "runId",
    "nodeId",
    "status",
    "detailInTurnItem",
    "kind",
    "markdown",
    "steps",
    "explanation",
];

/// A plan as `OrchestrationV2PlanArtifact` encodes it.
pub fn plan(plan: &Map<String, Value>) -> Map<String, Value> {
    let mut out = ordered(plan, PLAN);
    reorder_field(&mut out, "steps", |value| ordered_each(value, PLAN_STEP));
    out
}

/// A failure as `OrchestrationV2ProviderFailure` encodes it.
pub fn failure(failure: &Value) -> Value {
    ordered_value(failure, FAILURE)
}

/// `OrchestrationV2Subagent`.
const SUBAGENT: &[&str] = &[
    "id",
    "threadId",
    "runId",
    "parentNodeId",
    "origin",
    "createdBy",
    "driver",
    "providerInstanceId",
    "providerThreadId",
    "childThreadId",
    "remoteChild",
    "nativeTaskRef",
    "prompt",
    "title",
    "model",
    "modelSelection",
    "executedModel",
    "completionWake",
    "completionDelivery",
    "cancelledRunId",
    "status",
    "progress",
    "workflow",
    "result",
    "startedAt",
    "completedAt",
    "updatedAt",
    "promptOmitted",
    "resultOmitted",
];

/// A subagent as `OrchestrationV2Subagent` encodes it.
pub fn subagent(subagent: &Map<String, Value>) -> Map<String, Value> {
    let mut out = ordered(subagent, SUBAGENT);
    reorder_field(&mut out, "nativeTaskRef", |value| {
        ordered_value(value, PROVIDER_REF)
    });
    out
}

/// `OrchestrationV2AppThread`.
const APP_THREAD: &[&str] = &[
    "createdBy",
    "creationSource",
    "id",
    "projectId",
    "title",
    "providerInstanceId",
    "modelSelection",
    "runtimeMode",
    "interactionMode",
    "branch",
    "worktreePath",
    "linkedPullRequest",
    "pullRequests",
    "branchPullRequest",
    "issues",
    "activeProviderThreadId",
    "historyOrigin",
    "linkOrigin",
    "delegatedFrom",
    "workflowRun",
    "lineage",
    "forkedFrom",
    "createdAt",
    "updatedAt",
    "archivedAt",
    "settledOverride",
    "settledAt",
    "unsettledAt",
    "snoozedUntil",
    "snoozedAt",
    "lastSnoozeWakeAt",
    "limitRecovery",
    "guestShare",
    "pinnedAt",
    "autoSettleDisabledAt",
    "pinOrderKey",
    "activeOrderKey",
    "tags",
    "toolOverrides",
    "lastVisitedAt",
    "opens",
    "titleRegeneration",
    "lastTitleRegeneration",
    "titleRenamed",
    "rollbackRequestId",
    "rollbackFailure",
    "rollbackUnrestored",
    "deletedAt",
];

/// An app thread as `OrchestrationV2AppThread` encodes it, its top-level fields in order.
pub fn app_thread(thread: &Map<String, Value>) -> Map<String, Value> {
    ordered(thread, APP_THREAD)
}

/// The object a JSON value is, or an empty one.
pub fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_turn_item_takes_its_schema_order_and_drops_what_it_does_not_declare() {
        let item = json!({
            "id": "i",
            "type": "user_message",
            "createdBy": "user",
            "creationSource": "provider",
            "toolIcon": "x",
            "nativeItemRef": { "strength": "weak", "nativeId": "n", "driver": "acpRegistry" },
            "unknown": true,
        });
        let out = turn_item(item.as_object().unwrap());
        let keys: Vec<&str> = out.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "toolIcon",
                "id",
                "nativeItemRef",
                "createdBy",
                "creationSource",
                "type"
            ]
        );
        let reference: Vec<&str> = out["nativeItemRef"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(reference, ["driver", "nativeId", "strength"]);
    }
}
