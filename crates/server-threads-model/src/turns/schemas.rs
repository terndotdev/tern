//! What decoding with upstream's schemas adds to the payloads a turn writes: the defaults of
//! `withDecodingDefault` fields, at their place in the schema (`packages/contracts/src/
//! orchestrationV2.ts`). Upstream decodes the events the provider sends and the rows it reads
//! back, so an event built from either carries them, while one built in code does not.

use serde_json::{Map, Value, json};

/// The value decoding gives a field that is absent, for a defaulted one.
type Default = Option<fn() -> Value>;

/// `OrchestrationV2ProviderThread`'s fields in order, with the default of a defaulted one.
pub const PROVIDER_THREAD: &[(&str, Default)] = &[
    ("id", None),
    ("driver", None),
    ("providerInstanceId", None),
    ("providerSessionId", None),
    ("appThreadId", None),
    ("ownerNodeId", None),
    ("nativeThreadRef", None),
    ("nativeConversationHeadRef", None),
    ("status", None),
    ("firstRunOrdinal", None),
    ("lastRunOrdinal", None),
    ("handoffIds", None),
    ("forkedFrom", None),
    ("pendingBackgroundTasks", Some(|| json!([]))),
    ("contextUsage", Some(|| Value::Null)),
    ("nativeMetadata", Some(|| Value::Null)),
    ("goal", Some(|| Value::Null)),
    ("createdAt", None),
    ("updatedAt", None),
];

/// A provider thread as `OrchestrationV2ProviderThread` decodes it. `None` for a payload with a
/// key the schema does not have or without a required one, which Rust could not write back as
/// upstream would.
pub fn provider_thread(payload: &Map<String, Value>) -> Option<Map<String, Value>> {
    if payload
        .keys()
        .any(|key| !PROVIDER_THREAD.iter().any(|(field, _)| field == key))
    {
        return None;
    }
    let mut out = Map::new();
    for (key, default) in PROVIDER_THREAD {
        match (payload.get(*key), default) {
            (Some(value), _) => {
                out.insert((*key).to_owned(), value.clone());
            }
            (None, Some(default)) => {
                out.insert((*key).to_owned(), default());
            }
            (None, None) => return None,
        }
    }
    Some(out)
}

/// A provider session as `OrchestrationV2ProviderSession` decodes it: `extensionStatuses`
/// defaults to `[]`, right after `capabilities`.
pub fn provider_session(payload: &Map<String, Value>) -> Map<String, Value> {
    if payload.contains_key("extensionStatuses") {
        return payload.clone();
    }
    let mut out = Map::new();
    for (key, value) in payload {
        out.insert(key.clone(), value.clone());
        if key == "capabilities" {
            out.insert("extensionStatuses".into(), json!([]));
        }
    }
    out
}

/// A payload in order: `fields` first as listed, each only when set.
pub fn ordered(fields: &[(&str, Value)]) -> Map<String, Value> {
    fields
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

/// `OrchestrationV2Run`'s fields in order.
pub const RUN: &[&str] = &[
    "id",
    "threadId",
    "ordinal",
    "providerInstanceId",
    "modelSelection",
    "providerThreadId",
    "userMessageId",
    "rootNodeId",
    "activeAttemptId",
    "status",
    "queuePosition",
    "queueHeld",
    "explicitQueue",
    "steerWhenReadyRunId",
    "requestedAt",
    "startedAt",
    "completedAt",
    "checkpointId",
    "contextHandoffId",
    "restartContinuationOfRunId",
    "manualContinuationOfRunId",
    "usageLimitContinuationOfRunId",
    "delegatedTaskId",
    "workStartedAt",
    "restartCancelledBackgroundWork",
    "sourcePlanRef",
    "delegatedCompletion",
    "workspacePreparation",
    "freshContext",
    "outputSchema",
    "output",
    "failure",
];

/// `{ ...payload, ...changes }` as the schema encodes it: the fields of `order` in its order,
/// then any other in the payload's.
pub fn with(
    payload: &Map<String, Value>,
    changes: &[(&str, Value)],
    order: &[&str],
) -> Map<String, Value> {
    let mut merged = payload.clone();
    for (key, value) in changes {
        merged.insert((*key).to_owned(), value.clone());
    }
    let mut out = Map::new();
    for key in order {
        if let Some(value) = merged.shift_remove(*key) {
            out.insert((*key).to_owned(), value);
        }
    }
    out.extend(merged);
    out
}
