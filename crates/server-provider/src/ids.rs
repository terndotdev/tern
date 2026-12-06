//! The ids a turn writes, as `IdAllocatorV2` in `packages/provider-core/src/server/IdAllocator.ts`
//! makes them: a prefix and parts joined with `:`, each part `encodeURIComponent`-ed (`joinId`).

use tern_server_wire::uri::encode_uri_component;

/// `joinId(prefix, ...parts)`.
fn join(prefix: &str, parts: &[&str]) -> String {
    let mut id = prefix.to_owned();
    for part in parts {
        id.push(':');
        id.push_str(&encode_uri_component(part));
    }
    id
}

/// `derive.run`.
pub fn run(thread_id: &str, ordinal: i64) -> String {
    join(
        "run",
        &["thread", thread_id, "ordinal", &ordinal.to_string()],
    )
}

/// `derive.runAttempt`.
pub fn run_attempt(run_id: &str, attempt: i64) -> String {
    join(
        "run-attempt",
        &["run", run_id, "attempt", &attempt.to_string()],
    )
}

/// `derive.rootNode`.
pub fn root_node(run_id: &str) -> String {
    join("node", &["run", run_id, "root"])
}

/// `derive.rootNodeAttempt`: the root node of a run's later attempt.
pub fn root_node_attempt(run_id: &str, attempt: i64) -> String {
    join(
        "node",
        &["run", run_id, "attempt", &attempt.to_string(), "root"],
    )
}

/// `derive.messageTurnItem`.
pub fn message_item(message_id: &str) -> String {
    join("turn-item", &["message", message_id])
}

/// `derive.providerThread` without an instance: the placeholder a run's first message reserves.
pub fn provider_thread(driver: &str, native_thread_id: &str) -> String {
    join(
        "provider-thread",
        &["provider", driver, "native-thread", native_thread_id],
    )
}

/// `derive.checkpointScope` for a thread's root scope.
pub fn root_scope(thread_id: &str) -> String {
    join("checkpoint-scope", &["thread", thread_id, "name", "root"])
}

/// `allocate.thread`: a new thread of a project.
pub fn allocate_thread(project_id: &str) -> String {
    join(
        "thread",
        &["project", project_id, &uuid::Uuid::new_v4().to_string()],
    )
}

/// `allocate.message`: a new message of a thread, at `ordinal`.
pub fn allocate_message(thread_id: &str, ordinal: i64) -> String {
    join(
        "message",
        &[
            "thread",
            thread_id,
            "ordinal",
            &ordinal.to_string(),
            &uuid::Uuid::new_v4().to_string(),
        ],
    )
}

/// `allocate.providerSession`: a new session for one thread.
pub fn provider_session(instance_id: &str, thread_id: &str) -> String {
    join(
        "provider-session",
        &[
            "provider-instance",
            instance_id,
            "thread",
            thread_id,
            &uuid::Uuid::new_v4().to_string(),
        ],
    )
}

/// `allocate.contextTransfer`.
pub fn context_transfer(kind: &str, source_thread_id: &str, target_thread_id: &str) -> String {
    join(
        "context-transfer",
        &[
            "type",
            kind,
            "source-thread",
            source_thread_id,
            "target-thread",
            target_thread_id,
            &uuid::Uuid::new_v4().to_string(),
        ],
    )
}

/// `allocate.event({ threadId, commandId?, providerSessionId? })`.
pub fn event(
    thread_id: &str,
    command_id: Option<&str>,
    provider_session_id: Option<&str>,
) -> String {
    let mut parts = vec!["thread", thread_id];
    if let Some(command_id) = command_id {
        parts.extend(["command", command_id]);
    }
    if let Some(session) = provider_session_id {
        parts.extend(["provider-session", session]);
    }
    let uuid = uuid::Uuid::new_v4().to_string();
    parts.push(&uuid);
    join("event", &parts)
}

/// `derive.checkpoint`.
pub fn checkpoint(scope_id: &str, ordinal: i64) -> String {
    join(
        "checkpoint",
        &["scope", scope_id, "name", &ordinal.to_string()],
    )
}

/// `derive.turnItemFromProviderItem`.
pub fn provider_item(driver: &str, native_item_id: &str) -> String {
    join(
        "turn-item",
        &["provider", driver, "native-item", native_item_id],
    )
}

/// `derive.providerTurn`.
pub fn provider_turn(driver: &str, native_turn_id: &str) -> String {
    join(
        "provider-turn",
        &["provider", driver, "native-turn", native_turn_id],
    )
}

/// `failedProviderTurnId`: the provider turn a run whose turn failed to start ends with, the
/// attempt's own or one named for the failed attempt.
pub fn failed_provider_turn(
    driver: &str,
    attempt: &serde_json::Map<String, serde_json::Value>,
) -> String {
    match attempt
        .get("providerTurnId")
        .and_then(serde_json::Value::as_str)
    {
        Some(turn) => turn.to_owned(),
        None => provider_turn(
            driver,
            &format!(
                "failed:{}",
                attempt
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
            ),
        ),
    }
}

/// The checkpoint's turn item: the native item `checkpoint:<id>`.
pub fn checkpoint_item(driver: &str, checkpoint_id: &str) -> String {
    provider_item(driver, &format!("checkpoint:{checkpoint_id}"))
}

/// `derive.runSignalTurnItem`.
pub fn run_signal_item(run_id: &str, signal: &str) -> String {
    join("turn-item", &["run", run_id, "signal", signal])
}

/// `checkpointRefFor`: the Git ref a checkpoint names, from the first 32 hex digits of the
/// scope id's SHA-256, encoded as unpadded base64url text.
pub fn checkpoint_ref(scope_id: &str, ordinal: i64) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, scope_id.as_bytes());
    let hex: String = digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        "refs/t3/orchestration-v2/checkpoints/{}/ordinal/{ordinal}",
        tern_server_wire::encoding::base64url_encode(&hex.as_bytes()[..32])
    )
}
