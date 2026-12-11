//! The schemas inside a thread shell and a project shell that Rust re-encodes, from
//! `packages/contracts/src`. Stored rows and the wire share them, so each one turns a stored
//! value into the value upstream sends: fields in the schema's order, undeclared keys dropped,
//! strings trimmed as the schema trims them, and defaults filled in.

use serde_json::{Map, Value, json};

use tern_server_wire::schema::{
    Field, Kind, Stage, TRIMMED, defaulted, encode, encode_struct, js_trim, nullable, optional,
    optional_nullable, required,
};

const BOOLEAN: Kind = Kind::Boolean;
const POSITIVE: Kind = Kind::Int { min: Some(1) };
const NON_NEGATIVE: Kind = Kind::Int { min: Some(0) };
/// `IsoDateTime` is a plain string.
const ISO: Kind = Kind::String;

/// `OrchestrationV2AppThreadLineage` (`orchestrationV2.ts`).
pub const LINEAGE: Kind = Kind::Struct(&[
    nullable("parentThreadId", TRIMMED),
    nullable("relationshipToParent", Kind::Literal(&["fork", "subagent"])),
    required("rootThreadId", TRIMMED),
    optional("sideChat", BOOLEAN),
    optional("workflowStep", BOOLEAN),
]);

/// `OrchestrationV2AppThread.fields.forkedFrom`, without its `NullOr`.
pub const FORKED_FROM: Kind = Kind::Union(&[
    Kind::Struct(&[
        required("type", Kind::Literal(&["run"])),
        required("threadId", TRIMMED),
        required("runId", TRIMMED),
    ]),
    Kind::Struct(&[
        required("type", Kind::Literal(&["node"])),
        required("nodeId", TRIMMED),
    ]),
    Kind::Struct(&[
        required("type", Kind::Literal(&["provider_thread"])),
        required("providerThreadId", TRIMMED),
        optional("providerTurnId", TRIMMED),
    ]),
]);

/// `OrchestrationV2LinkOrigin`.
pub const LINK_ORIGIN: Kind = Kind::Struct(&[
    required("sessionId", TRIMMED),
    required("label", Kind::String),
    optional(
        "access",
        Kind::Literal(&[
            "read-only",
            "approval-required",
            "auto-accept-edits",
            "auto",
            "full-access",
        ]),
    ),
]);

/// `OrchestrationV2DelegatedFrom`.
pub const DELEGATED_FROM: Kind = Kind::Struct(&[
    required("environmentId", TRIMMED),
    required("threadId", TRIMMED),
    required("title", Kind::String),
]);

/// `OrchestrationV2WorkflowOrigin`, a thread's `workflowRun`.
pub const WORKFLOW_ORIGIN: Kind = Kind::Struct(&[
    required("environmentId", TRIMMED),
    required("runId", TRIMMED),
    required("workflow", TRIMMED),
    required("step", TRIMMED),
]);

/// `OrchestrationV2RuntimeRequestJson`, with the provider reference and answers kept as stored.
pub const RUNTIME_REQUEST: Kind = Kind::Struct(&[
    required("id", TRIMMED),
    required("nodeId", TRIMMED),
    nullable("providerTurnId", TRIMMED),
    nullable("nativeRequestRef", Kind::Unknown),
    required(
        "kind",
        Kind::Literal(&[
            "command",
            "file-read",
            "file-change",
            "mcp-elicitation",
            "permission",
            "dynamic_tool_call",
            "user_input",
            "auth_refresh",
        ]),
    ),
    required(
        "status",
        Kind::Literal(&["pending", "resolved", "expired", "cancelled"]),
    ),
    required(
        "responseCapability",
        Kind::Union(&[
            Kind::Struct(&[
                required("type", Kind::Literal(&["live"])),
                required("providerSessionId", TRIMMED),
                optional("supportsFeedback", BOOLEAN),
            ]),
            Kind::Struct(&[required("type", Kind::Literal(&["message"]))]),
            Kind::Struct(&[
                required("type", Kind::Literal(&["not_resumable"])),
                required("reason", Kind::String),
            ]),
        ]),
    ),
    required("createdAt", Kind::DateTime),
    nullable("resolvedAt", Kind::DateTime),
    optional(
        "decision",
        Kind::Literal(&[
            "accept",
            "acceptForSession",
            "acceptAlways",
            "decline",
            "cancel",
        ]),
    ),
    optional("feedback", Kind::String),
    optional("answers", Kind::Unknown),
]);

/// `OrchestrationV2LimitRecovery`.
pub const LIMIT_RECOVERY: Kind = Kind::Struct(&[
    optional("requestId", TRIMMED),
    required("runId", TRIMMED),
    required("resetAt", ISO),
    required("autoResume", BOOLEAN),
    optional("snooze", BOOLEAN),
]);

/// `ThreadToolOverrides` (`agentTools.ts`).
pub const TOOL_OVERRIDES: Kind = Kind::Struct(&[
    optional("mcpServers", Kind::Record(&BOOLEAN)),
    optional("skills", Kind::Record(&BOOLEAN)),
]);

/// The `titleRegeneration` struct.
pub const TITLE_REGENERATION: Kind = Kind::Struct(&[
    required("requestId", TRIMMED),
    required("startedAt", Kind::DateTime),
]);

/// `OrchestrationV2LastTitleRegeneration`.
pub const LAST_TITLE_REGENERATION: Kind = Kind::Struct(&[
    required("status", Kind::Literal(&["renamed", "unchanged", "failed"])),
    optional("message", Kind::String),
    required("requestId", TRIMMED),
    required("completedAt", Kind::DateTime),
]);

/// `LenientThreadOpens`: a value this build cannot read becomes `null`.
pub fn opens(value: &Value) -> Value {
    const PICK: Kind = Kind::Struct(&[
        required("query", Kind::MaxString(32)),
        required("at", Kind::Finite),
    ]);
    const OPENS: &[Field] = &[
        required("openedAt", Kind::Finite),
        required("score", Kind::Finite),
        required("picks", Kind::Array(&PICK)),
    ];
    let read = || {
        let object = value.as_object()?;
        let opens = encode_struct(OPENS, object, Stage::Decode)?;
        let score_ok = opens["score"].as_f64()? >= 0.0;
        let picks_ok = opens["picks"].as_array()?.len() <= 3;
        (score_ok && picks_ok).then_some(Value::Object(opens))
    };
    read().unwrap_or(Value::Null)
}

/// `StoredThreadTags`: strings, and an empty list for anything else.
pub fn tags(value: &Value) -> Vec<Value> {
    match value.as_array() {
        Some(tags) if tags.iter().all(Value::is_string) => tags.clone(),
        _ => Vec::new(),
    }
}

/// `ProviderOptionSelections`: the canonical array, or the legacy object upstream turns into one.
fn option_selections(value: &Value) -> Option<Value> {
    const SELECTION: &[Field] = &[
        required("id", TRIMMED),
        required("value", Kind::Union(&[TRIMMED, Kind::Boolean])),
    ];
    if let Some(selections) = value.as_array() {
        return selections
            .iter()
            .map(|selection| {
                encode_struct(SELECTION, selection.as_object()?, Stage::Decode).map(Value::Object)
            })
            .collect::<Option<Vec<_>>>()
            .map(Value::Array);
    }
    // `coerceLegacyOptionsObjectToArray` walks `Object.entries`, which lists keys that look like
    // array indexes first. serde keeps the stored order, so such keys are refused.
    let record = value.as_object()?;
    if record
        .keys()
        .any(|key| !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let mut out = Vec::new();
    for (key, value) in record {
        let id = js_trim(key);
        if id.is_empty() {
            continue;
        }
        let value = match value {
            Value::String(text) => {
                let text = js_trim(text);
                if text.is_empty() {
                    continue;
                }
                Value::String(text.to_owned())
            }
            Value::Bool(_) => value.clone(),
            _ => continue,
        };
        out.push(json!({ "id": id, "value": value }));
    }
    Some(Value::Array(out))
}

/// `ModelSelection` (`modelSelection.ts`): the stored source shape, with `provider` as the legacy
/// name of `instanceId` and a `null` `options` dropped, decoded to the wire shape.
pub const MODEL_SELECTION: Kind = Kind::Custom(model_selection);

fn model_selection(value: &Value) -> Option<Value> {
    let raw = value.as_object()?;
    let instance_id = match raw.get("instanceId") {
        Some(id) => Some(id),
        None => raw.get("provider").filter(|provider| provider.is_string()),
    };
    let mut out = Map::new();
    out.insert("instanceId".to_owned(), encode(&Kind::Slug, instance_id?)?);
    out.insert("model".to_owned(), encode(&TRIMMED, raw.get("model")?)?);
    match raw.get("options") {
        None | Some(Value::Null) => {}
        Some(options) => {
            out.insert("options".to_owned(), option_selections(options)?);
        }
    }
    Some(Value::Object(out))
}

/// `ThreadLinkedPullRequest` (`threadPullRequest.ts`).
pub const LINKED_PULL_REQUEST: Kind = Kind::Struct(&[
    required("projectId", TRIMMED),
    required("repository", TRIMMED),
    required("number", POSITIVE),
    required("url", TRIMMED),
]);

const PULL_REQUEST_STATE: Kind = Kind::Literal(&["open", "closed", "merged"]);

/// `PullRequestActor` (`pullRequest.ts`).
const PULL_REQUEST_ACTOR: Kind = Kind::Struct(&[
    optional("isBot", BOOLEAN),
    required("login", TRIMMED),
    nullable("name", Kind::String),
    nullable("avatarUrl", Kind::String),
]);

const PULL_REQUEST_SNAPSHOT: Kind = Kind::Struct(&[
    required("state", PULL_REQUEST_STATE),
    required("title", TRIMMED),
    required("headBranch", Kind::GitRef),
    required("baseBranch", Kind::GitRef),
    required("isDraft", BOOLEAN),
    nullable("updatedAt", ISO),
    required("syncedAt", ISO),
    optional_nullable("closedAt", Kind::String),
    optional_nullable("mergedAt", Kind::String),
    optional_nullable("author", PULL_REQUEST_ACTOR),
    optional("additions", NON_NEGATIVE),
    optional("deletions", NON_NEGATIVE),
    optional("changedFiles", NON_NEGATIVE),
    optional_nullable(
        "reviewDecision",
        Kind::Literal(&["approved", "changes-requested", "review-required"]),
    ),
    optional_nullable(
        "checksState",
        Kind::Literal(&["passing", "failing", "pending"]),
    ),
    optional("autoMergeEnabled", BOOLEAN),
    optional(
        "mergeability",
        Kind::Literal(&["mergeable", "conflicting", "unknown"]),
    ),
    optional("rebaseRequired", BOOLEAN),
]);

const PULL_REQUEST_STACK: Kind = Kind::Struct(&[
    required("kind", Kind::Literal(&["native"])),
    required("id", TRIMMED),
    required("number", POSITIVE),
    required("url", TRIMMED),
    required("base", Kind::GitRef),
    required(
        "layers",
        Kind::Array(&Kind::Struct(&[
            required("number", POSITIVE),
            required("headBranch", Kind::GitRef),
            required("state", PULL_REQUEST_STATE),
        ])),
    ),
]);

fn empty_array() -> Value {
    Value::Array(Vec::new())
}

const TRIMMED_LIST: Kind = Kind::Array(&TRIMMED);

const PULL_REQUEST_WATCH: Kind = Kind::Struct(&[
    required("startedAt", ISO),
    nullable("headSha", TRIMMED),
    required("failedChecks", TRIMMED_LIST),
    required("passed", BOOLEAN),
    defaulted("passedChecks", TRIMMED_LIST, empty_array),
    optional("owedChecks", TRIMMED_LIST),
    optional("awaitingApproval", TRIMMED_LIST),
    optional("approvalAnnounced", BOOLEAN),
    required("remarksThrough", ISO),
    required("remarkIds", TRIMMED_LIST),
    required("conflicting", BOOLEAN),
    optional("rebaseRequired", BOOLEAN),
    optional_nullable("mergeQueueRemovalId", TRIMMED),
    required("wakes", NON_NEGATIVE),
    optional("awaitingBaseline", Kind::Literal(&["all", "checks"])),
    optional_nullable("checksAwaitedSince", ISO),
    optional("checksPending", BOOLEAN),
    optional("until", Kind::Literal(&["merged"])),
]);

/// `ThreadPullRequestLink`.
pub const PULL_REQUEST_LINK: Kind = Kind::Struct(&[
    required("host", TRIMMED),
    required("repository", TRIMMED),
    required("number", POSITIVE),
    required("url", TRIMMED),
    optional("repositoryWebUrl", TRIMMED),
    required(
        "source",
        Kind::Literal(&["manual", "created", "agent", "stack", "stack-dismissed"]),
    ),
    required("linkedAt", ISO),
    nullable("snapshot", PULL_REQUEST_SNAPSHOT),
    nullable("stack", PULL_REQUEST_STACK),
    optional("watch", PULL_REQUEST_WATCH),
    optional("endedWatch", PULL_REQUEST_WATCH),
]);

/// `IssueTrackerKind` (`issue.ts`): a trimmed name of at most 64 characters matching
/// `^[a-z][a-z0-9-]*$`.
fn issue_tracker(value: &Value) -> Option<Value> {
    let Some(Value::String(kind)) = encode(&TRIMMED, value) else {
        return None;
    };
    let mut chars = kind.chars();
    let valid = kind.len() <= 64
        && chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    valid.then_some(Value::String(kind))
}

/// `ThreadIssueLink` (`issue.ts`).
pub const THREAD_ISSUE_LINK: Kind = Kind::Struct(&[
    required("tracker", Kind::Custom(issue_tracker)),
    required("host", TRIMMED),
    required("scope", TRIMMED),
    required("key", TRIMMED),
    required("projectId", TRIMMED),
    required("url", TRIMMED),
    required("source", Kind::Literal(&["manual", "agent"])),
    required("linkedAt", ISO),
    required("displayKey", TRIMMED),
    required("title", TRIMMED),
]);

/// `Schema.Literal(true)`.
fn only_true(value: &Value) -> Option<Value> {
    (*value == Value::Bool(true)).then(|| value.clone())
}

/// `OrchestrationV2PendingBackgroundTask`'s members (`orchestrationV2.ts`): the shared
/// `PendingBackgroundTaskFields`, then each kind's own.
macro_rules! pending_task {
    ($kind:literal $(, $extra:expr)*) => {
        Kind::Struct(&[
            optional("command", Kind::String),
            optional("itemId", TRIMMED),
            optional("sourceThreadId", TRIMMED),
            required("taskId", TRIMMED),
            optional("description", TRIMMED),
            optional("parentTaskId", TRIMMED),
            optional("nativeItemId", TRIMMED),
            optional("runId", TRIMMED),
            optional("awaited", Kind::Custom(only_true)),
            required("kind", Kind::Literal(&[$kind])),
            $($extra,)*
        ])
    };
}

/// `OrchestrationV2PendingBackgroundTask` for the kinds it knows.
pub const PENDING_BACKGROUND_TASK: Kind = Kind::Union(&[
    pending_task!(
        "subagent",
        optional("providerInstanceId", Kind::Slug),
        optional("childThreadId", TRIMMED)
    ),
    pending_task!("command"),
    pending_task!("monitor"),
    pending_task!("background_task"),
]);

/// A stored `OrchestrationV2PendingBackgroundTask` as upstream decodes it: a known kind in full,
/// and any other kind (or none) as the background task `kindUnionWithFallback` makes of it.
pub fn decode_pending_task(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    match object.get("kind") {
        Some(Value::String(kind))
            if ["subagent", "command", "monitor", "background_task"].contains(&kind.as_str()) =>
        {
            encode(&PENDING_BACKGROUND_TASK, value)
        }
        None | Some(Value::String(_)) => {
            let mut task = encode_struct(UNKNOWN_PENDING_TASK, object, Stage::Decode)?;
            let mut fallback = Map::new();
            for key in ["taskId", "description", "parentTaskId"] {
                if let Some(value) = task.remove(key) {
                    fallback.insert(key.to_owned(), value);
                }
            }
            fallback.insert("kind".to_owned(), json!("background_task"));
            Some(Value::Object(fallback))
        }
        Some(_) => None,
    }
}

/// The fallback member's fields: the shared ones, and any `kind`.
const UNKNOWN_PENDING_TASK: &[Field] = &[
    optional("command", Kind::String),
    optional("itemId", TRIMMED),
    optional("sourceThreadId", TRIMMED),
    required("taskId", TRIMMED),
    optional("description", TRIMMED),
    optional("parentTaskId", TRIMMED),
    optional("nativeItemId", TRIMMED),
    optional("runId", TRIMMED),
    optional("awaited", Kind::Custom(only_true)),
    optional("kind", Kind::String),
];

/// `OrchestrationV2ProviderGoal`.
pub const PROVIDER_GOAL: Kind = Kind::Struct(&[
    required("objective", TRIMMED),
    required(
        "status",
        Kind::Literal(&[
            "active",
            "paused",
            "blocked",
            "usage_limited",
            "budget_limited",
            "complete",
        ]),
    ),
    optional("tokensUsed", NON_NEGATIVE),
    optional_nullable("tokenBudget", NON_NEGATIVE),
    optional("timeUsedSeconds", NON_NEGATIVE),
    optional("checks", NON_NEGATIVE),
    optional("lastCheck", Kind::String),
]);

const SCRIPT_ICON: Kind = Kind::Literal(&["play", "test", "lint", "configure", "build", "debug"]);

/// `ProjectScript` (`project.ts`).
pub const PROJECT_SCRIPT: Kind = Kind::Struct(&[
    required("id", TRIMMED),
    required("name", TRIMMED),
    required("command", TRIMMED),
    required("icon", SCRIPT_ICON),
    required("runOnWorktreeCreate", BOOLEAN),
    optional("runOnSettle", BOOLEAN),
    optional("stopOnSettle", BOOLEAN),
    optional("async", BOOLEAN),
    optional("previewUrl", TRIMMED),
    optional("autoOpenPreview", BOOLEAN),
]);

/// `ProjectTrackedFolders`: at most 128 `ProjectTrackedFolder`s.
pub fn tracked_folders(value: &Value) -> Option<Value> {
    const FOLDER: Kind = Kind::Struct(&[
        required("path", TRIMMED),
        required("name", Kind::Trimmed { max: Some(128) }),
        optional("discovered", BOOLEAN),
    ]);
    let folders = encode(&Kind::Array(&FOLDER), value)?;
    (folders.as_array()?.len() <= 128).then_some(folders)
}

const ICON_COLOR: Kind = Kind::Literal(&[
    "gray", "red", "orange", "amber", "yellow", "lime", "green", "emerald", "teal", "cyan", "sky",
    "blue", "indigo", "violet", "purple", "fuchsia", "pink", "rose",
]);

/// `StoredProjectIcon` decoded and encoded again as `ReceivedProjectIcon`: a lucide icon that
/// carries a legacy monogram becomes a monogram. The icon name and monogram text patterns are
/// upstream's to check when it writes them; Rust only checks their lengths.
pub fn project_icon(value: &Value) -> Option<Value> {
    let icon = value.as_object()?;
    let short = |key: &str, max: usize| encode(&Kind::Trimmed { max: Some(max) }, icon.get(key)?);
    let color = || encode(&ICON_COLOR, icon.get("color")?);
    match icon.get("kind")?.as_str()? {
        "lucide" => {
            let name = short("name", 64)?;
            let color = color()?;
            let monogram = match (icon.get("monogramText"), icon.get("monogram")) {
                (Some(text), _) | (None, Some(text)) => {
                    Some(encode(&Kind::Trimmed { max: Some(32) }, text)?)
                }
                (None, None) => None,
            };
            // Both legacy keys are checked when present, as decoding checks every field.
            if let (Some(_), Some(other)) = (icon.get("monogramText"), icon.get("monogram")) {
                encode(&Kind::Trimmed { max: Some(32) }, other)?;
            }
            Some(match monogram {
                Some(text) => json!({ "kind": "monogram", "text": text, "color": color }),
                None => json!({ "kind": "lucide", "name": name, "color": color }),
            })
        }
        "emoji" => Some(json!({ "kind": "emoji", "emoji": short("emoji", 32)? })),
        "monogram" => {
            Some(json!({ "kind": "monogram", "text": short("text", 32)?, "color": color()? }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: Option<Value>) -> String {
        serde_json::to_string(&value.expect("encodes")).unwrap()
    }

    #[test]
    fn a_model_selection_takes_the_legacy_provider_and_drops_null_options() {
        assert_eq!(
            text(encode(
                &MODEL_SELECTION,
                &json!({ "model": " gpt-5 ", "provider": "codex", "options": null })
            )),
            r#"{"instanceId":"codex","model":"gpt-5"}"#
        );
        assert_eq!(
            text(encode(
                &MODEL_SELECTION,
                &json!({ "options": [{ "value": " high ", "id": "effort" }], "instanceId": "claudeAgent", "model": "opus" })
            )),
            r#"{"instanceId":"claudeAgent","model":"opus","options":[{"id":"effort","value":"high"}]}"#
        );
        // `provider` counts only as a string; `instanceId` wins when present.
        assert!(encode(&MODEL_SELECTION, &json!({ "model": "m", "provider": 1 })).is_none());
        assert_eq!(
            text(encode(
                &MODEL_SELECTION,
                &json!({ "model": "m", "provider": "codex", "instanceId": "claudeAgent" })
            )),
            r#"{"instanceId":"claudeAgent","model":"m"}"#
        );
    }

    #[test]
    fn legacy_option_objects_become_arrays_unless_their_order_would_change() {
        assert_eq!(
            text(encode(
                &MODEL_SELECTION,
                &json!({ "instanceId": "codex", "model": "m", "options": { " fast ": true, "effort": " ", "plan": "x", "n": 1 } })
            )),
            r#"{"instanceId":"codex","model":"m","options":[{"id":"fast","value":true},{"id":"plan","value":"x"}]}"#
        );
        assert!(
            encode(
                &MODEL_SELECTION,
                &json!({ "instanceId": "codex", "model": "m", "options": { "b": true, "1": true } })
            )
            .is_none()
        );
    }

    #[test]
    fn unreadable_opens_become_null_and_tags_become_empty() {
        let opens_value =
            json!({ "picks": [{ "at": 1.5, "query": "q" }], "score": 0.25, "openedAt": 1 });
        assert_eq!(
            serde_json::to_string(&opens(&opens_value)).unwrap(),
            r#"{"openedAt":1,"score":0.25,"picks":[{"query":"q","at":1.5}]}"#
        );
        for unreadable in [
            json!({ "openedAt": 1, "score": -1, "picks": [] }),
            json!({ "openedAt": 1, "score": 1, "picks": [{}, {}, {}, {}] }),
            json!("x"),
        ] {
            assert_eq!(opens(&unreadable), Value::Null, "{unreadable}");
        }
        assert_eq!(tags(&json!(["a", 1])), Vec::<Value>::new());
        assert_eq!(tags(&json!(["a"])), vec![json!("a")]);
    }

    #[test]
    fn a_legacy_monogram_icon_is_sent_as_a_monogram() {
        assert_eq!(
            text(project_icon(
                &json!({ "kind": "lucide", "name": "box", "color": "red", "monogram": " AB " })
            )),
            r#"{"kind":"monogram","text":"AB","color":"red"}"#
        );
        assert_eq!(
            text(project_icon(
                &json!({ "color": "red", "name": "box", "kind": "lucide" })
            )),
            r#"{"kind":"lucide","name":"box","color":"red"}"#
        );
        assert!(project_icon(&json!({ "kind": "sticker" })).is_none());
    }

    #[test]
    fn a_pull_request_watch_fills_its_passed_checks() {
        let link = json!({
            "host": "github.com", "repository": "o/r", "number": 7, "url": "https://github.com/o/r/pull/7",
            "source": "created", "linkedAt": "2026-12-01T00:00:00.000Z", "snapshot": null, "stack": null,
            "watch": { "startedAt": "s", "headSha": null, "failedChecks": [], "passed": false,
                "remarksThrough": "r", "remarkIds": [], "conflicting": false, "wakes": 0 }
        });
        let encoded = encode(&PULL_REQUEST_LINK, &link).unwrap();
        assert_eq!(encoded["watch"]["passedChecks"], json!([]));
    }

    #[test]
    fn a_pull_request_snapshot_keeps_its_optional_auto_merge_flag() {
        let mut snapshot = json!({
            "state": "open", "title": "Add a feature", "headBranch": "feat/a",
            "baseBranch": "main", "isDraft": false, "updatedAt": null,
            "syncedAt": "2026-12-01T00:00:00.000Z",
        });
        let encoded = encode(&PULL_REQUEST_SNAPSHOT, &snapshot).unwrap();
        assert!(encoded.get("autoMergeEnabled").is_none());
        for enabled in [true, false] {
            snapshot["autoMergeEnabled"] = json!(enabled);
            let encoded = encode(&PULL_REQUEST_SNAPSHOT, &snapshot).unwrap();
            assert_eq!(encoded["autoMergeEnabled"], enabled);
        }
    }

    #[test]
    fn git_ref_names_keep_unicode_white_space() {
        assert_eq!(
            encode(&Kind::GitRef, &json!("\t main\u{a0} ")),
            Some(json!("main\u{a0}"))
        );
        assert_eq!(encode(&Kind::GitRef, &json!(" \n")), None);
    }
}
