//! The ids the server and its adapters write, as `IdAllocatorV2` in
//! `packages/provider-core/src/server/IdAllocator.ts` makes them: a prefix and parts joined with
//! `:`, each part `encodeURIComponent`-ed (`joinId`). The `derive` ids are the same for the same
//! input; the `allocate` ids end with a random UUID.
//!
//! Every adapter, Rust or Node, names what it reports with these, so the rows it writes are the
//! rows upstream's adapter writes. `allocate.project` is not ported, since nothing outside
//! upstream's tests makes it.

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
    provider_thread_of(driver, None, native_thread_id)
}

/// `derive.providerThread` (`deriveProviderThread`).
pub fn provider_thread_of(
    driver: &str,
    instance_id: Option<&str>,
    native_thread_id: &str,
) -> String {
    join(
        "provider-thread",
        &native_parts(driver, instance_id, native_thread_id),
    )
}

/// `derive.threadFromProviderThread` (`deriveThreadFromProviderThread`).
pub fn thread_from_provider_thread(
    driver: &str,
    instance_id: Option<&str>,
    native_thread_id: &str,
) -> String {
    join(
        "thread",
        &native_parts(driver, instance_id, native_thread_id),
    )
}

/// The parts both of the above name a native thread with.
fn native_parts<'a>(
    driver: &'a str,
    instance_id: Option<&'a str>,
    native_thread_id: &'a str,
) -> Vec<&'a str> {
    let mut parts = vec!["provider", driver];
    if let Some(instance_id) = instance_id {
        parts.extend(["provider-instance", instance_id]);
    }
    parts.extend(["native-thread", native_thread_id]);
    parts
}

/// `derive.subagentThread`: a short id hashed from the one `thread_from_provider_thread` gives,
/// since agents quote subagent ids back to the thread tools. A child already stored under that
/// longer id (one of `legacy`) keeps it (`layerWithLegacySubagentThreads`).
pub fn subagent_thread(
    driver: &str,
    instance_id: Option<&str>,
    native_thread_id: &str,
    legacy: &std::collections::HashSet<String>,
) -> String {
    let long = thread_from_provider_thread(driver, instance_id, native_thread_id);
    if legacy.contains(&long) {
        return long;
    }
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, long.as_bytes());
    format!("thread:subagent:{}", &hex(digest.as_ref())[..16])
}

/// `deriveReimportedProviderThread`.
pub fn reimported_provider_thread(provider_thread_id: &str, thread_id: &str) -> String {
    join(
        "provider-thread",
        &["reimport", thread_id, provider_thread_id],
    )
}

/// `derive.providerSession`: the one session an instance shares between threads.
pub fn shared_provider_session(instance_id: &str) -> String {
    join(
        "provider-session",
        &["provider-instance", instance_id, "shared"],
    )
}

/// `DELEGATED_TASK_THREAD_PREFIX`.
const DELEGATED_TASK_THREAD_PREFIX: &str = "thread:delegated-task:";

/// `derive.delegatedTaskThread`.
pub fn delegated_task_thread(command_id: &str) -> String {
    format!(
        "{DELEGATED_TASK_THREAD_PREFIX}{}",
        encode_uri_component(command_id)
    )
}

/// `isDelegatedTaskThread`.
pub fn is_delegated_task_thread(thread_id: &str) -> bool {
    thread_id.starts_with(DELEGATED_TASK_THREAD_PREFIX)
}

/// `derive.delegatedTaskNode`.
pub fn delegated_task_node(command_id: &str) -> String {
    join("node", &["delegated-task", command_id])
}

/// `derive.delegatedTaskMessage`.
pub fn delegated_task_message(command_id: &str) -> String {
    join("message", &["delegated-task", command_id])
}

/// `derive.delegatedTaskTurnItem`.
pub fn delegated_task_item(command_id: &str) -> String {
    join("turn-item", &["delegated-task", command_id])
}

/// `derive.createdThreadTurnItem`.
pub fn created_thread_item(command_id: &str) -> String {
    join("turn-item", &["created-thread", command_id])
}

/// `derive.nodeFromProviderItem`.
pub fn provider_item_node(driver: &str, native_item_id: &str) -> String {
    join("node", &["provider", driver, "native-item", native_item_id])
}

/// `derive.messageFromProviderItem`.
pub fn provider_item_message(driver: &str, native_item_id: &str) -> String {
    join(
        "message",
        &["provider", driver, "native-item", native_item_id],
    )
}

/// `derive.approvalNode`: the node a runtime request runs as.
pub fn runtime_request_node(request_id: &str) -> String {
    join("node", &["runtime-request", request_id])
}

/// `derive.approvalTurnItem`: the card a runtime request shows as.
pub fn runtime_request_item(request_id: &str) -> String {
    join("turn-item", &["runtime-request", request_id])
}

/// `allocate.runtimeRequest`: a new question or approval an adapter asks.
pub fn allocate_runtime_request(
    driver: &str,
    provider_turn_id: Option<&str>,
    native_request_id: Option<&str>,
) -> String {
    let mut parts = vec!["provider", driver];
    if let Some(turn) = provider_turn_id {
        parts.extend(["provider-turn", turn]);
    }
    if let Some(native) = native_request_id {
        parts.extend(["native-request", native]);
    }
    random("runtime-request", parts)
}

/// `allocate.rawEvent`: a provider's native event, as an adapter logs it.
pub fn allocate_raw_event(provider_session_id: &str, method: Option<&str>) -> String {
    let mut parts = vec!["provider-session", provider_session_id];
    if let Some(method) = method {
        parts.extend(["method", method]);
    }
    random("raw-event", parts)
}

/// `allocate.plan`: a plan an adapter reports.
pub fn allocate_plan(thread_id: &str, driver: &str, run_id: Option<&str>) -> String {
    let mut parts = vec!["thread", thread_id, "provider", driver];
    if let Some(run_id) = run_id {
        parts.extend(["run", run_id]);
    }
    random("plan", parts)
}

/// `allocate.contextHandoff`.
pub fn allocate_context_handoff(
    thread_id: &str,
    from_instance_id: &str,
    to_instance_id: &str,
) -> String {
    random(
        "context-handoff",
        vec![
            "thread",
            thread_id,
            "from-provider-instance",
            from_instance_id,
            "to-provider-instance",
            to_instance_id,
        ],
    )
}

/// `allocate.checkpointScope`.
pub fn checkpoint_scope(thread_id: &str, name: &str) -> String {
    join("checkpoint-scope", &["thread", thread_id, "name", name])
}

/// `randomId`: the parts, then a new UUID.
fn random(prefix: &str, parts: Vec<&str>) -> String {
    let uuid = uuid::Uuid::new_v4().to_string();
    let mut parts = parts;
    parts.push(&uuid);
    join(prefix, &parts)
}

/// Lowercase hex digits, as Node's `digest("hex")` writes them.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `allocate.checkpointScope` for a thread's root scope.
pub fn root_scope(thread_id: &str) -> String {
    checkpoint_scope(thread_id, "root")
}

/// `allocate.thread`: a new thread of a project.
pub fn allocate_thread(project_id: &str) -> String {
    join(
        "thread",
        &["project", project_id, &uuid::Uuid::new_v4().to_string()],
    )
}

/// `allocate.command`: a command the server sends itself, named for its fixture and command, as
/// a delegated task's wake is (`delegated-completion`, `dispatch`).
pub fn allocate_command(fixture: &str, command: &str) -> String {
    join(
        "command",
        &[
            "fixture",
            fixture,
            command,
            &uuid::Uuid::new_v4().to_string(),
        ],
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

/// `scopeRef`: a Git ref under a checkpoint scope (`ordinal/<n>` or `pre-rewind`), from the first
/// 32 hex digits of the scope id's SHA-256 encoded as unpadded base64url text.
pub fn checkpoint_scope_ref(scope_id: &str, name: &str) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, scope_id.as_bytes());
    let hex = hex(digest.as_ref());
    format!(
        "{CHECKPOINT_REFS}{}/{name}",
        tern_server_wire::encoding::base64url_encode(&hex.as_bytes()[..32])
    )
}

/// Where checkpoints' refs are.
const CHECKPOINT_REFS: &str = "refs/tern/orchestration-v2/checkpoints/";
/// Where they were before #910, which checkpoints recorded then still name.
const FORMER_CHECKPOINT_REFS: &str = "refs/t3/orchestration-v2/checkpoints/";

/// The name a checkpoint's ref had before #910, or `None` for a ref that is not named as today's.
pub fn former_checkpoint_ref(checkpoint_ref: &str) -> Option<String> {
    let name = checkpoint_ref.strip_prefix(CHECKPOINT_REFS)?;
    Some(format!("{FORMER_CHECKPOINT_REFS}{name}"))
}

/// `checkpointRefFor`: the Git ref a checkpoint names (`ordinal/<ordinal>`).
pub fn checkpoint_ref(scope_id: &str, ordinal: i64) -> String {
    checkpoint_scope_ref(scope_id, &format!("ordinal/{ordinal}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hashes come from Python's `hashlib`. Were one to change, a subagent's thread or a
    /// checkpoint a version before wrote would not be found.
    #[test]
    fn hashed_ids_are_the_ones_already_stored() {
        assert_eq!(
            subagent_thread("codex", Some("work"), "native-1", &Default::default()),
            "thread:subagent:06d18986581fa99a"
        );
        assert_eq!(
            checkpoint_scope_ref("scope-1", "ordinal/3"),
            "refs/tern/orchestration-v2/checkpoints/MjBmZTY2ZDA5OTA0ZGYxM2FlNzRhOWVhNGVlOWFjMDU/ordinal/3"
        );
    }
}
