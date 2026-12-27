//! What `ProviderTurnStartService.start` decides for a run own mode starts, without I/O: how a
//! run that cannot start is settled (`settleRunBeforeStart`) and which server command settles it,
//! the provider thread as the runtime loaded it (`providerThreadLoadKey`), the running transition
//! and its events, the context usage the running provider thread carries
//! (`contextUsageForHandoff`), the prompt with the context handed over ahead of it, the turn's
//! input and operation, and the note that tells the model who sent a message
//! (`withMessageSenderNote`); with a Resume the provider takes as its own, the message the server
//! looks at before the turn, the native thread an account command targets, the side chat's
//! context a run carries or retires, how the session gets the provider thread (`load`), what a
//! thread's MCP session is prepared from (`McpFacts`), and which failed resume moves to a fresh
//! session.
//! `tern-server-threads`' `turns::start` reads the run's records, opens the session, calls the
//! adapter and writes what comes back.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use tern_server_wire::schema::js_trim;

use super::commands;
use super::domain::Domain;
use super::schemas::{self, PROVIDER_THREAD};

/// `ProviderResumeUnsupportedError`.
pub const RESUME_UNSUPPORTED: &str =
    "This provider cannot resume without a new message. Send a message to continue.";

/// `ProviderCompactionUnsupportedError`.
pub const COMPACTION_UNSUPPORTED: &str =
    "This provider does not support /compact. Start a new thread to continue with a fresh context.";

/// `RESUME_PROMPT`: the request a resume sends when pending context makes it a prompted turn.
pub const RESUME_PROMPT: &str = "Continue where you left off.";

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> &'a str {
    payload.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn native_id(thread: &Map<String, Value>) -> Option<&str> {
    thread
        .get("nativeThreadRef")
        .and_then(|reference| reference.get("nativeId"))
        .and_then(Value::as_str)
}

/// Whether the start effect still has this run to start: it waits for its turn, on this thread.
pub fn startable(run: &Map<String, Value>, thread_id: &str) -> bool {
    text(run, "status") == "starting" && text(run, "threadId") == thread_id
}

/// Whether the run a write is for is current (`writeIfRunCurrent`): stored in `status` with the
/// attempt `attempt_id` active. `stored` is its status and active attempt, when it is stored.
pub fn is_current(stored: Option<(&str, Option<&str>)>, status: &str, attempt_id: &str) -> bool {
    stored == Some((status, Some(attempt_id)))
}

/// The runtime policy a thread's turn runs with: its modes, in the folder `cwd`. The tracked
/// folders it reaches are added as `workspace` when it has any.
pub fn runtime_policy(thread: &Map<String, Value>, cwd: &str) -> Value {
    json!({
        "runtimeMode": thread["runtimeMode"],
        "interactionMode": thread["interactionMode"],
        "cwd": cwd,
    })
}

/// The place in its checkpoint scope of the baseline a run's turn starts from: the state the run
/// before it left.
pub fn baseline_ordinal(run: &Map<String, Value>) -> i64 {
    (run["ordinal"].as_i64().unwrap_or(1) - 1).max(0)
}

/// How the session gets the provider thread a turn runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Load<'a, R, F> {
    /// The fresh one a recovery already started.
    Recovered(&'a R),
    /// The session holds it as the turn needs it.
    Held,
    /// Forked from another thread's native conversation (`forkThread`).
    Fork(&'a F),
    /// The provider starts its first native conversation (`ensureThread`).
    Ensure,
    /// The provider loads its native conversation again (`resumeThread`).
    Resume,
}

/// How the session gets the provider thread: a recovery's fresh one first, then the one it holds
/// (`held`), then a fork's, else a new native conversation or the stored one's.
pub fn load<'a, R, F>(
    recovered: Option<&'a R>,
    held: bool,
    fork: Option<&'a F>,
    provider_thread: &Map<String, Value>,
) -> Load<'a, R, F> {
    if let Some(recovered) = recovered {
        Load::Recovered(recovered)
    } else if held {
        Load::Held
    } else if let Some(fork) = fork {
        Load::Fork(fork)
    } else if provider_thread["nativeThreadRef"].is_null() {
        Load::Ensure
    } else {
        Load::Resume
    }
}

/// What the session is sent for a provider thread without a native conversation (`ensureThread`),
/// without the thread's title when it has none.
pub fn ensure_input(
    thread: &Map<String, Value>,
    provider_thread: &Map<String, Value>,
    session_id: &str,
    model_selection: &Value,
    runtime_policy: &Value,
) -> Value {
    let mut input = json!({
        "threadId": text(thread, "id"),
        "title": thread["title"],
        "modelSelection": model_selection,
        "runtimePolicy": runtime_policy,
        "providerSessionId": session_id,
        "existingProviderThread": provider_thread,
    });
    if input["title"].is_null()
        && let Some(input) = input.as_object_mut()
    {
        input.shift_remove("title");
    }
    input
}

/// What the session is sent to load a native conversation again (`resumeThread`). Every adapter
/// refuses a provider thread whose status is `error`: its conversation broke, or a backup file
/// brought it from another computer. Only that refusal hands the thread's own history over.
pub fn resume_input(
    thread_id: &str,
    provider_thread: &Map<String, Value>,
    model_selection: &Value,
    runtime_policy: &Value,
) -> Value {
    json!({
        "providerThread": provider_thread,
        "threadId": thread_id,
        "modelSelection": model_selection,
        "runtimePolicy": runtime_policy,
    })
}

/// The provider thread a native fork made, which must name its native conversation.
pub fn forked_thread(answer: &Value) -> Result<Map<String, Value>, String> {
    answer
        .as_object()
        .filter(|_| answer["nativeThreadRef"]["nativeId"].is_string())
        .cloned()
        .ok_or_else(|| "Codex returned an invalid forked thread.".to_owned())
}

/// What a thread's MCP session is prepared from (`agentAccessSettings`, `prepareMcpSession`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpFacts {
    pub project_id: Option<String>,
    pub tool_overrides: Option<Value>,
    /// The thread is another's subagent.
    pub subagent: bool,
}

impl McpFacts {
    pub fn of(thread: &Value) -> Self {
        Self {
            project_id: thread["projectId"].as_str().map(str::to_owned),
            tool_overrides: thread
                .get("toolOverrides")
                .filter(|value| !value.is_null())
                .cloned(),
            subagent: thread["lineage"]["relationshipToParent"] == "subagent",
        }
    }
}

/// Whether a provider with these capabilities waits for background work through its tools.
pub fn waits_in_background(capabilities: &Value) -> bool {
    capabilities["tools"]["supportsBackgroundWait"] == true
}

/// The failure an adapter's error describes (`providerFailure`), such as a usage limit.
pub fn described_failure(data: Option<&Value>) -> Option<Value> {
    data?
        .get("providerFailure")
        .filter(|failure| failure.is_object())
        .cloned()
}

/// How `settle_before_start` settles a run.
#[derive(Debug, Clone, PartialEq)]
pub struct Settle {
    pub signal: &'static str,
    pub status: &'static str,
    /// The run, attempt and node get `startedAt`.
    pub started: bool,
    pub provider_instance_id: Option<String>,
    pub item_provider_thread_id: Option<String>,
    /// The item's type and its own fields.
    pub item: Vec<(&'static str, Value)>,
    pub provider_thread_update: bool,
}

/// `settleRunBeforeStart` for a turn that could not start: an error item with the failure the
/// adapter described, or an unknown one with `message`.
pub fn start_failure(failure: Option<Value>, message: &str) -> Settle {
    let failure = failure.unwrap_or_else(|| {
        json!({
            "class": "unknown", "message": message, "code": null, "retryable": null,
        })
    });
    let title = if failure["class"] == "usage_limit" {
        "Usage limit reached"
    } else {
        "Turn failed to start"
    };
    Settle {
        signal: "provider-turn-start-failure",
        status: "failed",
        started: false,
        provider_instance_id: None,
        item_provider_thread_id: None,
        item: vec![
            ("title", json!(title)),
            ("type", json!("error")),
            ("failure", failure),
        ],
        provider_thread_update: false,
    }
}

/// Whether a `/compact` would summarize nothing: it carries no inline history, so with a full
/// summary still pending for the native thread the session holds none of the conversation.
pub fn compacts_without_history(
    compact: bool,
    injects_history: bool,
    pending_handoffs: &[Value],
    native_id: Option<&str>,
) -> bool {
    compact
        && !injects_history
        && pending_handoffs.iter().any(|handoff| {
            let delivery = &handoff["delivery"];
            handoff["strategy"] == "full_thread_summary"
                && (native_id.is_none()
                    || delivery["nativeThreadId"].as_str() != native_id
                    || delivery["status"] == "pending")
        })
}

/// A `/compact` the session holds no history for fails with the driver's compaction item.
pub fn empty_compaction(driver: &str) -> Settle {
    Settle {
        signal: "empty-compaction",
        status: "failed",
        started: true,
        provider_instance_id: None,
        item_provider_thread_id: None,
        item: vec![
            ("title", json!("Nothing to compact yet")),
            ("type", json!("compaction")),
            ("driver", json!(driver)),
            (
                "summary",
                json!(
                    "This thread's earlier conversation reaches the agent with your next message. Send a message before compacting."
                ),
            ),
        ],
        provider_thread_update: true,
    }
}

/// What a turn carries besides its message, any of which turns a Resume into a prompted turn.
#[derive(Debug, Clone, Copy, Default)]
pub struct PendingContext {
    pub handoffs: bool,
    pub side_chat: bool,
    pub recovery: bool,
    pub restart_note: bool,
    /// Items or images of earlier runs that never reached the provider.
    pub missed: bool,
}

impl PendingContext {
    pub fn any(self) -> bool {
        self.handoffs || self.side_chat || self.recovery || self.restart_note || self.missed
    }
}

/// A Resume with no pending context to prompt with needs the provider's native resume.
pub fn resume_unsupported(resume: bool, resumes_turns: bool, pending: PendingContext) -> bool {
    resume && !resumes_turns && !pending.any()
}

/// The settle of a Resume the provider cannot take, with `failure` made of
/// [`RESUME_UNSUPPORTED`].
pub fn resume_unsupported_settle(failure: Value) -> Settle {
    Settle {
        signal: "resume-unsupported",
        status: "failed",
        started: false,
        provider_instance_id: None,
        item_provider_thread_id: None,
        item: vec![
            ("title", json!("Native resume is unavailable")),
            ("type", json!("error")),
            ("failure", failure),
        ],
        provider_thread_update: false,
    }
}

/// Whether the server fails a `/compact` itself: the thread has no message other than one.
pub fn compacts_empty_thread(user_text: &str, conversation: bool) -> bool {
    commands::is_compaction(user_text, &[]) && !conversation
}

/// Where a command the server answers itself is recorded: the native thread it targets, else the
/// run's provider thread, on the target's instance.
#[derive(Debug, Clone, Copy)]
pub struct CommandTarget<'a> {
    pub instance: &'a str,
    pub native_thread: Option<&'a str>,
    pub provider_thread_id: &'a str,
}

/// What the server did with a command before the turn started.
#[derive(Debug, Clone, Copy)]
pub enum Command<'a> {
    /// `/compact` on a thread with nothing to compact.
    EmptyThread,
    /// The provider's sign-out failed, with why.
    SignOutFailed(&'a str),
    /// The provider signed out on `text`, the message's text.
    SignedOut(&'a str),
}

/// The settle of a command the server answered itself (`tryHandlePromptCommand`).
pub fn command_settle(target: CommandTarget<'_>, command: Command<'_>) -> Settle {
    let settle = |signal, status, item| Settle {
        signal,
        status,
        started: true,
        provider_instance_id: Some(target.instance.to_owned()),
        item_provider_thread_id: Some(
            target
                .native_thread
                .unwrap_or(target.provider_thread_id)
                .to_owned(),
        ),
        item,
        provider_thread_update: true,
    };
    let failure = |title: &str, class: &str, message: &str| {
        vec![
            ("title", json!(title)),
            ("type", json!("error")),
            (
                "failure",
                json!({ "class": class, "message": message, "code": null, "retryable": null }),
            ),
        ]
    };
    match command {
        Command::EmptyThread => settle(
            "empty-compaction",
            "failed",
            failure(
                "Cannot compact an empty thread",
                "validation_error",
                "Start a conversation before compacting this thread.",
            ),
        ),
        Command::SignOutFailed(detail) => settle(
            "provider-sign-out",
            "failed",
            failure("Provider sign-out failed", "permission_error", detail),
        ),
        Command::SignedOut(user_text) => settle(
            "provider-sign-out",
            "completed",
            vec![
                ("title", json!("Provider signed out")),
                ("type", json!("command_execution")),
                ("input", json!(js_trim(user_text))),
                ("output", json!("Provider signed out")),
                ("exitCode", json!(0)),
            ],
        ),
    }
}

/// The settle of a message a provider's prompt command looked at (`handled`): the sign-out it
/// made or failed to make, or `None` when the provider takes the message as a turn.
pub fn prompt_command_settle(
    target: CommandTarget<'_>,
    handled: &Result<bool, String>,
    user_text: &str,
) -> Option<Settle> {
    match handled {
        Err(detail) => Some(command_settle(target, Command::SignOutFailed(detail))),
        Ok(true) => Some(command_settle(target, Command::SignedOut(user_text))),
        Ok(false) => None,
    }
}

/// The records a settle before start writes, as the run still starting has them.
#[derive(Debug, Clone, Copy)]
pub struct SettleFacts<'a> {
    /// The item's id (`ids::run_signal_item` of the run and the settle's signal).
    pub item_id: &'a str,
    pub thread_id: &'a str,
    pub run_id: &'a str,
    pub run: &'a Map<String, Value>,
    pub attempt: &'a Map<String, Value>,
    pub root_node: &'a Map<String, Value>,
    pub provider_thread: &'a Map<String, Value>,
    /// The next turn item ordinal of the run.
    pub ordinal: i64,
    pub now: &'a str,
}

/// How a failed settle's failure is made: `makeProviderFailure` of a compaction's summary as a
/// validation error, and `terminalFailure` of an item's own failure.
pub struct FailureOf<'a> {
    pub compaction: &'a dyn Fn(Option<&str>) -> Value,
    pub terminal: &'a dyn Fn(&Value) -> Value,
}

/// `settleRunBeforeStart`'s events: an item, then the run, its attempt and its root node settled,
/// and the provider thread let go when asked.
pub fn settle_events(
    facts: &SettleFacts<'_>,
    settle: &Settle,
    failure_of: &FailureOf<'_>,
) -> Vec<Domain> {
    let SettleFacts {
        item_id,
        thread_id,
        run_id,
        run,
        attempt,
        root_node,
        provider_thread,
        ordinal,
        now,
    } = *facts;
    let root_id = text(root_node, "id").to_owned();
    let mut item = vec![
        ("id", json!(item_id)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(root_id)),
        (
            "providerThreadId",
            settle
                .item_provider_thread_id
                .clone()
                .map_or_else(|| run["providerThreadId"].clone(), Value::from),
        ),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(ordinal)),
        ("status", json!(settle.status)),
        ("startedAt", json!(now)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
    ];
    // The item's own fields follow, its title where upstream's spread puts it.
    for (key, value) in &settle.item {
        if *key == "title" {
            item.insert(10, (key, value.clone()));
        } else {
            item.push((key, value.clone()));
        }
    }
    let mut item = schemas::ordered(&item);
    let settled = |mut payload: Map<String, Value>| {
        payload.insert("status".into(), json!(settle.status));
        if settle.started {
            payload.insert("startedAt".into(), json!(now));
        }
        payload.insert("completedAt".into(), json!(now));
        payload
    };
    let instance = settle
        .provider_instance_id
        .clone()
        .or_else(|| run["providerInstanceId"].as_str().map(str::to_owned));
    let event = |kind: &'static str, payload: Map<String, Value>| Domain {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.to_owned()),
        node_id: Some(root_id.clone()),
        provider_instance_id: instance.clone(),
        occurred_at: now.to_owned(),
        payload,
        ..Domain::default()
    };
    let mut run = settled(run.clone());
    if settle.status == "failed" {
        let failure = if item.get("type").and_then(Value::as_str) == Some("compaction") {
            (failure_of.compaction)(item.get("summary").and_then(Value::as_str))
        } else {
            let failure = (failure_of.terminal)(item.get("failure").unwrap_or(&Value::Null));
            item.insert("failure".into(), failure.clone());
            failure
        };
        run.insert("failure".into(), failure);
    }
    let mut events = vec![
        event("turn-item.updated", item),
        event("run.updated", run),
        event("run-attempt.updated", settled(attempt.clone())),
        event("node.updated", settled(root_node.clone())),
    ];
    if settle.provider_thread_update {
        let mut thread = provider_thread.clone();
        let status = if thread.get("status") == Some(&json!("error")) {
            "error"
        } else if thread.get("nativeThreadRef").is_none_or(Value::is_null) {
            "not_loaded"
        } else {
            "idle"
        };
        thread.insert("status".into(), json!(status));
        thread.insert("updatedAt".into(), json!(now));
        events.push(event("provider-thread.updated", thread));
    }
    events
}

/// The side chat's context a fresh run retires: each carried handoff superseded.
pub fn retired_side_chat(
    carried: Vec<Map<String, Value>>,
    thread_id: &str,
    run: &Map<String, Value>,
    updated_at: &str,
) -> Vec<Domain> {
    carried
        .into_iter()
        .map(|mut handoff| {
            handoff.insert("status".into(), json!("superseded"));
            handoff.insert("updatedAt".into(), json!(updated_at));
            Domain {
                kind: "context-handoff.updated",
                thread_id: thread_id.to_owned(),
                run_id: Some(text(run, "id").to_owned()),
                provider_instance_id: Some(text(run, "providerInstanceId").to_owned()),
                occurred_at: updated_at.to_owned(),
                payload: handoff,
                ..Domain::default()
            }
        })
        .collect()
}

/// What `session.open` is sent for a thread: the native thread a session opened again loads as it
/// opens, unless it broke, and the item identity version it was written with. The MCP session
/// follows, when the thread has one.
pub fn open_input(
    thread_id: &str,
    session_id: &str,
    model_selection: &Value,
    runtime_policy: &Value,
    provider_thread: &Map<String, Value>,
) -> Value {
    let mut input = json!({
        "threadId": thread_id,
        "providerSessionId": session_id,
        "modelSelection": model_selection,
        "runtimePolicy": runtime_policy,
    });
    // A session opened again for a thread it served before, once a detach or the idle
    // release closed it, loads the native thread as it opens. The ACP drivers read no
    // `resumeFromSession`, so it is not sent.
    if provider_thread["status"] != "error"
        && let Some(native) = provider_thread["nativeThreadRef"]["nativeId"].as_str()
    {
        input["initialNativeThreadId"] = json!(native);
    }
    let version = &provider_thread["nativeMetadata"]["itemIdentityVersion"];
    if !version.is_null() {
        input["initialProviderItemIdentityVersion"] = version.clone();
    }
    input
}

/// The driver an opened session reports, `acpRegistry` when it names none.
pub fn session_driver(provider_session: &Map<String, Value>) -> String {
    provider_session
        .get("driver")
        .and_then(Value::as_str)
        .unwrap_or("acpRegistry")
        .to_owned()
}

/// `provider-session.attached` for a session just opened.
pub fn attached(
    thread_id: &str,
    driver: &str,
    instance_id: &str,
    now: &str,
    provider_session: Map<String, Value>,
) -> Domain {
    Domain {
        kind: "provider-session.attached",
        thread_id: thread_id.to_owned(),
        driver: Some(driver.to_owned()),
        provider_instance_id: Some(instance_id.to_owned()),
        occurred_at: now.to_owned(),
        payload: provider_session,
        ..Domain::default()
    }
}

/// `providerThreadLoadKey`: the provider thread as the runtime knows it, with the model and the
/// runtime policy it was loaded with. A turn with another model, mode or folder loads the thread
/// again (`resumeThread`), which hands the adapter the new ones.
pub fn load_key(
    provider_thread: &Map<String, Value>,
    model_selection: &Value,
    policy: &Value,
) -> String {
    let native = &provider_thread
        .get("nativeThreadRef")
        .unwrap_or(&Value::Null);
    let thread = match (native["driver"].as_str(), native["nativeId"].as_str()) {
        (Some(driver), Some(id)) => format!("{driver}:{id}"),
        _ => text(provider_thread, "id").to_owned(),
    };
    json!([thread, model_selection, policy]).to_string()
}

/// `outcomeUnknown`: the provider may have acted on a request it never answered, so a replacement
/// session would split the conversation.
pub fn outcome_unknown(value: &Value) -> bool {
    if value.get("outcomeUnknown") == Some(&Value::Bool(true)) {
        return true;
    }
    if value.get("_tag").and_then(Value::as_str) == Some("CodexAppServerUnresponsiveError") {
        return true;
    }
    if value
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| {
            name == "CodexAppServerUnresponsiveError" || name == "(CodexAppServerUnresponsiveError)"
        })
    {
        return true;
    }
    value.get("cause").is_some_and(outcome_unknown)
}

/// Whether a turn that did not start, for the adapter's `error`, leaves its native conversation
/// behind, so the next one starts a fresh one. The provider may no longer have it, as when Claude
/// Code has deleted an old transcript, or an ACP agent that cannot open a session again was
/// stopped (`session_lost`). And one a recovery opened for this very turn (`recovered`)
/// may never have come to be, and holds nothing to lose, unless the provider only refused the
/// prompt (`refusedBeforePrompt`).
pub fn abandons_conversation(error: Option<&Value>, recovered: bool) -> bool {
    fn lost(error: &Value) -> bool {
        error["_tag"] == "ClaudeConversationNotFoundError"
            || error["reason"] == "session_lost"
            || error.get("cause").is_some_and(lost)
    }
    let refused = error.is_some_and(|error| error["refusedBeforePrompt"] == true);
    error.is_some_and(lost) || (recovered && !refused)
}

/// What the running transition reads: the starting run's records, the provider thread the
/// session loaded and the session it runs on.
#[derive(Debug, Clone, Copy)]
pub struct RunningFacts<'a> {
    pub thread: &'a Map<String, Value>,
    pub run: &'a Map<String, Value>,
    pub attempt: &'a Map<String, Value>,
    pub root_node: &'a Map<String, Value>,
    /// The stored provider thread.
    pub stored: &'a Map<String, Value>,
    /// The provider thread as the session loaded it.
    pub loaded: &'a Map<String, Value>,
    pub driver: &'a str,
    pub session_id: &'a str,
    pub now: &'a str,
}

/// The records a run's running transition writes.
#[derive(Debug, Clone, PartialEq)]
pub struct Running {
    pub provider_thread: Map<String, Value>,
    pub run: Map<String, Value>,
    pub attempt: Map<String, Value>,
    pub root_node: Map<String, Value>,
    /// The native thread the turn runs on, when the loaded thread has one.
    pub native_thread_id: Option<String>,
}

/// The provider thread a running turn writes: the loaded one with the stored one's identity,
/// in schema order. Fields neither has stay absent.
fn running_provider_thread(facts: &RunningFacts<'_>, context_usage: Value) -> Map<String, Value> {
    let RunningFacts {
        stored,
        loaded,
        run,
        thread,
        ..
    } = *facts;
    let first = stored
        .get("firstRunOrdinal")
        .filter(|ordinal| !ordinal.is_null())
        .cloned()
        .unwrap_or_else(|| run["ordinal"].clone());
    let overrides: [(&str, Value); 14] = [
        ("contextUsage", context_usage),
        ("id", stored["id"].clone()),
        ("driver", json!(facts.driver)),
        ("providerInstanceId", run["providerInstanceId"].clone()),
        ("providerSessionId", json!(facts.session_id)),
        ("appThreadId", json!(text(thread, "id"))),
        ("ownerNodeId", stored["ownerNodeId"].clone()),
        ("firstRunOrdinal", first),
        ("lastRunOrdinal", run["ordinal"].clone()),
        ("handoffIds", stored["handoffIds"].clone()),
        (
            "forkedFrom",
            loaded
                .get("forkedFrom")
                .filter(|from| !from.is_null())
                .or_else(|| stored.get("forkedFrom"))
                .cloned()
                .unwrap_or_default(),
        ),
        ("status", json!("active")),
        ("createdAt", stored["createdAt"].clone()),
        ("updatedAt", json!(facts.now)),
    ];
    let mut out = Map::new();
    for (key, _) in PROVIDER_THREAD {
        if let Some((_, value)) = overrides.iter().find(|(field, _)| field == key) {
            out.insert((*key).to_owned(), value.clone());
        } else if let Some(value) = loaded.get(*key) {
            out.insert((*key).to_owned(), value.clone());
        }
    }
    out
}

/// The running transition: the provider thread active on the session, and the run, its attempt
/// (with the native thread it runs on and the modes it started in) and its root node running.
pub fn running(facts: &RunningFacts<'_>, context_usage: Value) -> Running {
    let provider_thread = running_provider_thread(facts, context_usage);
    let now = facts.now;
    let mut run = facts.run.clone();
    run.insert("status".into(), json!("running"));
    if run.get("startedAt").is_none_or(Value::is_null) {
        run.insert("startedAt".into(), json!(now));
    }
    let native_thread_id = native_id(&provider_thread).map(str::to_owned);
    let mut attempt = Map::new();
    for (key, value) in facts.attempt {
        attempt.insert(key.clone(), value.clone());
        if key == "id"
            && let Some(native) = &native_thread_id
        {
            attempt.insert("nativeThreadId".into(), json!(native));
        }
    }
    attempt.insert("status".into(), json!("running"));
    attempt.insert("startedAt".into(), json!(now));
    attempt.insert(
        "startedModes".into(),
        json!({
            "runtimeMode": facts.thread["runtimeMode"],
            "interactionMode": facts.thread["interactionMode"],
        }),
    );
    let mut root_node = facts.root_node.clone();
    root_node.insert("status".into(), json!("running"));
    root_node.insert("startedAt".into(), json!(now));
    Running {
        provider_thread,
        run,
        attempt,
        root_node,
        native_thread_id,
    }
}

/// What the running transition's events carry beside its records.
#[derive(Debug, Clone)]
pub struct RunningEvents<'a> {
    pub thread_id: &'a str,
    pub instance_id: &'a str,
    pub driver: &'a str,
    pub now: &'a str,
    /// The session as it reports itself.
    pub session: Map<String, Value>,
    /// The native fork's context transfer, consumed by the running provider thread.
    pub fork_consumed: Option<Map<String, Value>>,
    /// The item a replacement session shows, once it commits with the running transition.
    pub recovered_item: Option<Map<String, Value>>,
}

/// The running transition's events, in the order they are written: the session and the provider
/// thread, the recovery's item and the fork's transfer, then the run, its attempt and its node.
pub fn running_events(running: &Running, carried: RunningEvents<'_>) -> Vec<Domain> {
    let RunningEvents {
        thread_id,
        instance_id,
        driver,
        now,
        session,
        fork_consumed,
        recovered_item,
    } = carried;
    let run_id = text(&running.run, "id");
    let root_id = text(&running.root_node, "id");
    let run_scoped = |kind: &'static str, payload: &Map<String, Value>| Domain {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.to_owned()),
        node_id: Some(root_id.to_owned()),
        provider_instance_id: Some(instance_id.to_owned()),
        occurred_at: now.to_owned(),
        payload: payload.clone(),
        ..Domain::default()
    };
    let mut events = vec![
        Domain {
            kind: "provider-session.updated",
            thread_id: thread_id.to_owned(),
            driver: Some(driver.to_owned()),
            provider_instance_id: Some(instance_id.to_owned()),
            occurred_at: now.to_owned(),
            payload: session,
            ..Domain::default()
        },
        Domain {
            kind: "provider-thread.updated",
            thread_id: thread_id.to_owned(),
            driver: Some(driver.to_owned()),
            provider_instance_id: Some(instance_id.to_owned()),
            occurred_at: now.to_owned(),
            payload: running.provider_thread.clone(),
            ..Domain::default()
        },
        run_scoped("run.updated", &running.run),
        run_scoped("run-attempt.updated", &running.attempt),
        run_scoped("node.updated", &running.root_node),
    ];
    if let Some(consumed) = &fork_consumed {
        events.insert(2, run_scoped("context-transfer.updated", consumed));
    }
    // Shown only once the replacement session commits with the running transition.
    if let Some(item) = recovered_item {
        events.insert(
            2,
            Domain {
                kind: "turn-item.updated",
                thread_id: thread_id.to_owned(),
                run_id: Some(run_id.to_owned()),
                provider_instance_id: Some(instance_id.to_owned()),
                occurred_at: now.to_owned(),
                payload: item,
                ..Domain::default()
            },
        );
    }
    events
}

/// The usage the latest provider turn of a native thread reported, with its run's model
/// (`latestNativeContextUsage`), from `(tokenUsage, run)` rows in the order they were written:
/// the first row with the latest `updatedAt` wins.
pub fn latest_measured(
    rows: impl IntoIterator<Item = (Value, Value)>,
) -> Option<(Map<String, Value>, Value)> {
    let mut latest: Option<(String, Map<String, Value>, Value)> = None;
    for (usage, run) in rows {
        let reported_at = usage["updatedAt"].as_str().unwrap_or_default().to_owned();
        if latest
            .as_ref()
            .is_some_and(|(latest, _, _)| latest.as_str() >= reported_at.as_str())
        {
            continue;
        }
        let mut measured = Map::new();
        measured.insert("usedTokens".into(), usage["usedTokens"].clone());
        if usage["maxTokens"].as_f64().is_some_and(|max| max > 0.0) {
            measured.insert("maxTokens".into(), usage["maxTokens"].clone());
        }
        latest = Some((reported_at, measured, run["modelSelection"].clone()));
    }
    latest.map(|(_, usage, selection)| (usage, selection))
}

/// The context usage the running provider thread carries, or the model window to ask for first.
#[derive(Debug, Clone, PartialEq)]
pub enum Usage {
    /// The usage it carries as is, `null` for none.
    Carry(Value),
    /// The model changed: only the tokens used carry over, with the window the session reports
    /// for the new model against `previous_selection` ([`windowed_usage`]).
    Ask {
        usage: Value,
        previous_selection: Value,
    },
}

/// `contextUsageForHandoff`: what the native thread measured last (`measured`) over the usage
/// the thread holds, while the session runs the same native thread. `earlier_selection` is the
/// model of the last run before this one that started on the provider thread.
pub fn handoff_usage(
    loaded: &Map<String, Value>,
    stored: &Map<String, Value>,
    measured: Option<(Map<String, Value>, Value)>,
    earlier_selection: Option<Value>,
    selection: &Value,
) -> Usage {
    let thread_usage = [loaded.get("contextUsage"), stored.get("contextUsage")]
        .into_iter()
        .flatten()
        .find(|usage| !usage.is_null())
        .cloned();
    let previous_selection = measured
        .as_ref()
        .map(|(_, selection)| selection.clone())
        .or(earlier_selection);
    let previous_usage = match (measured, thread_usage) {
        (Some((usage, _)), thread_usage) => {
            let mut merged = match thread_usage {
                Some(Value::Object(thread_usage)) => thread_usage,
                _ => Map::new(),
            };
            merged.extend(usage);
            Some(Value::Object(merged))
        }
        (None, thread_usage) => thread_usage,
    };
    let Some(previous_usage) = previous_usage.filter(|_| native_id(loaded) == native_id(stored))
    else {
        return Usage::Carry(Value::Null);
    };
    let Some(previous_selection) = previous_selection
        .filter(|previous| !super::selection::selections_equal(previous, selection))
    else {
        return Usage::Carry(previous_usage);
    };
    Usage::Ask {
        usage: previous_usage,
        previous_selection,
    }
}

/// The usage carried to another model: the tokens used, with the window the session reported
/// (`answer`) unless the earlier measure still holds (`canReuseContextUsage`,
/// `getModelContextWindow`).
pub fn windowed_usage(previous_usage: &Value, answer: &Value) -> Value {
    let reported = previous_usage["maxTokens"]
        .as_f64()
        .filter(|max| *max > 0.0)
        .map(|_| previous_usage["maxTokens"].clone());
    let max_tokens = if answer["reuse"] == true {
        reported
    } else {
        Some(answer["window"].clone())
            .filter(|window| !window.is_null())
            .or(reported)
    };
    let mut usage = json!({ "usedTokens": previous_usage["usedTokens"] });
    if let Some(max_tokens) = max_tokens {
        usage["maxTokens"] = max_tokens;
    }
    usage
}

/// The images of earlier runs that never reached the provider, ahead of the turn's own, less
/// those it already carries; and whether any rode along.
pub fn carry_missed(missed: Vec<Value>, attachments: Vec<Value>) -> (Vec<Value>, bool) {
    let current: Vec<Value> = attachments
        .iter()
        .map(|attachment| attachment["id"].clone())
        .collect();
    let mut carried: Vec<Value> = missed
        .into_iter()
        .filter(|attachment| !current.contains(&attachment["id"]))
        .collect();
    let any = !carried.is_empty();
    carried.extend(attachments);
    (carried, any)
}

/// What the handoff budget measures: the note of work a restart cut, ahead of the message.
pub fn budget_text(user_text: &str, restart_note: &str) -> String {
    if restart_note.is_empty() {
        user_text.to_owned()
    } else {
        format!("{restart_note}\n\n{user_text}")
    }
}

/// The handed over conversation ahead of the user's text (`startWithHandoffs`).
pub fn with_inline_context(context: &str, user_text: &str) -> String {
    if context.is_empty() {
        user_text.to_owned()
    } else {
        format!("{context}\n\nUser message:\n{user_text}")
    }
}

/// What a turn's prompt is made of.
#[derive(Debug, Clone, Copy)]
pub struct PromptFacts<'a> {
    /// The message's text for the provider, with its sender's note.
    pub user_text: &'a str,
    /// The conversation the handoffs deliver inline.
    pub delivered_context: &'a str,
    /// The side chat's context, which waits for a turn that sends a prompt.
    pub side_chat_context: &'a str,
    pub restart_note: &'a str,
    /// Images of earlier runs ride on the prompt.
    pub carried_missed: bool,
    /// The run is a Resume the provider takes as its own native resume.
    pub resume: bool,
    /// A command's turn leaves the context for the next turn.
    pub slash_command: bool,
}

/// The prompt a turn sends, and whether it stays a native resume.
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub text: String,
    pub resume: bool,
}

/// The prompt: the delivered conversation, the side chat's context and the restart's note ride
/// ahead of the request. Pending context or images turn a Resume into a prompted turn, which
/// needs a request.
pub fn prompt(facts: &PromptFacts<'_>) -> Prompt {
    let inline = [
        facts.delivered_context,
        facts.side_chat_context,
        facts.restart_note,
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    let prompted = !inline.is_empty() || facts.carried_missed;
    let resume = facts.resume && !prompted;
    let text = if facts.slash_command {
        facts.user_text.to_owned()
    } else {
        let request = if facts.resume && prompted && facts.user_text.is_empty() {
            RESUME_PROMPT
        } else {
            facts.user_text
        };
        with_inline_context(&inline, request)
    };
    Prompt { text, resume }
}

/// The side chat's context a turn carries: only a turn that sends a prompt.
pub fn side_chat_context(
    handoff: Option<&Map<String, Value>>,
    compact: bool,
    slash_command: bool,
) -> &str {
    match handoff {
        Some(handoff) if !compact && !slash_command => text(handoff, "summaryText"),
        _ => "",
    }
}

/// What a turn's input is made of.
#[derive(Debug, Clone, Copy)]
pub struct TurnFacts<'a> {
    /// The thread as the turn sees it, with the running provider thread active.
    pub app_thread: Option<&'a Map<String, Value>>,
    pub thread_id: &'a str,
    pub run_id: &'a str,
    pub run_ordinal: &'a Value,
    pub provider_turn_ordinal: i64,
    pub native_thread_has_turns: bool,
    pub attempt_id: &'a str,
    pub root_node_id: &'a str,
    pub provider_thread: &'a Map<String, Value>,
    /// The run's own message.
    pub message: &'a Map<String, Value>,
    pub prompt: &'a Prompt,
    /// The message's text for the provider, with its sender's note.
    pub user_text: &'a str,
    pub attachments: &'a [Value],
    pub model_selection: &'a Value,
    pub runtime_policy: &'a Value,
}

/// The input of the turn's operation. A native resume sends no message, only the id of the one
/// that asked for it.
pub fn turn_input(facts: &TurnFacts<'_>) -> Value {
    let message = facts.message;
    let prompt = &facts.prompt.text;
    let mut input = json!({
        "appThread": facts.app_thread.cloned().map(Value::Object).unwrap_or(Value::Null),
        "threadId": facts.thread_id,
        "runId": facts.run_id,
        "runOrdinal": facts.run_ordinal,
        "providerTurnOrdinal": facts.provider_turn_ordinal,
        "nativeThreadHasTurns": facts.native_thread_has_turns,
        "attemptId": facts.attempt_id,
        "rootNodeId": facts.root_node_id,
        "providerThread": facts.provider_thread,
        "message": {
            "messageId": message["id"],
            "text": prompt,
            "attachments": facts.attachments,
            "createdBy": message["createdBy"],
            "creationSource": message["creationSource"],
        },
        "modelSelection": facts.model_selection,
        "runtimePolicy": facts.runtime_policy,
    });
    if *prompt != facts.user_text {
        input["inlineContextLength"] =
            json!(prompt.encode_utf16().count() - facts.user_text.encode_utf16().count());
    }
    if facts.prompt.resume
        && let Some(fields) = input.as_object_mut()
    {
        fields.shift_remove("message");
        fields.insert("messageId".into(), message["id"].clone());
    }
    input
}

/// The operation that starts a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOperation {
    ResumeTurn,
    StartTurn,
    CompactThread,
}

/// The operation a turn runs, or why the provider cannot: `/compact` alone runs the provider's
/// compaction, which a session may not have, and pending context that ended up delivered
/// natively leaves a resume to the provider.
pub fn turn_operation(
    resume: bool,
    compact: bool,
    compacts: bool,
    resumes_turns: bool,
) -> Result<TurnOperation, &'static str> {
    if resume {
        if resumes_turns {
            Ok(TurnOperation::ResumeTurn)
        } else {
            Err(RESUME_UNSUPPORTED)
        }
    } else if !compact {
        Ok(TurnOperation::StartTurn)
    } else if compacts {
        Ok(TurnOperation::CompactThread)
    } else {
        Err(COMPACTION_UNSUPPORTED)
    }
}

/// The `turn.terminal` a running run's stream gets when its turn did not start: a failed turn
/// whose failure is written when the run settles. With `broken`, no later turn goes on in the
/// native conversation: the next one hands the thread's history to a fresh one.
pub fn failed_start_terminal(
    driver: &str,
    provider_thread_id: &str,
    provider_turn_id: &str,
    provider_turn_ordinal: i64,
    failure: Value,
    broken: bool,
) -> Value {
    json!({
        "type": "turn.terminal",
        "driver": driver,
        "status": "failed",
        "providerThreadId": provider_thread_id,
        "providerTurnId": provider_turn_id,
        "failureItemOrdinal": provider_turn_ordinal * 100 + 1,
        "threadDisposition": if broken { "broken" } else { "reusable" },
        "failure": failure,
        "failureItemPersisted": false,
    })
}

/// `LEADING_COMMAND`: a slash command or a skill mention such as `$deploy`, which providers read
/// from the start of a prompt.
#[expect(
    clippy::expect_used,
    reason = "this fixed pattern uses supported character classes and has balanced groups"
)]
static LEADING_COMMAND: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:/|\p{Sc}[a-zA-Z0-9:_-]*[a-zA-Z])").expect("a valid pattern")
});

/// `withMessageSenderNote`: a message an agent or a scheduled task sent tells the model who sent
/// it, in a line before its text. Upstream's lines name its product; tern's name none.
pub fn with_sender_note(message: &Map<String, Value>, text: &str) -> String {
    let field = |key: &str| message.get(key).and_then(Value::as_str);
    let agent = field("createdBy") == Some("agent");
    let quoted = |id: &str| serde_json::to_string(id).unwrap_or_default();
    let linked_sender = message.get("linkedSender").and_then(Value::as_object);
    let note = if agent
        && let Some(linked) = linked_sender
        && let (Some(sender), Some(env_id)) = (
            linked.get("threadId").and_then(Value::as_str),
            linked.get("environmentId").and_then(Value::as_str),
        ) {
        format!(
            "[The agent in thread {} on linked environment {} sent this message, not the user.]",
            quoted(sender),
            quoted(env_id),
        )
    } else {
        match (agent, field("senderThreadId"), field("scheduledTaskId")) {
            (true, Some(sender), _) => format!(
                "[The agent in thread {} sent this message, not the user.]",
                quoted(sender)
            ),
            (_, _, Some(task)) => format!(
                "[Scheduled task {} sent this prompt, not the user typing in this chat.]",
                quoted(task)
            ),
            (true, None, None) if field("creationSource") == Some("mcp") => {
                "[This message came through the app's tools, not from the user typing in this chat.]"
                    .to_owned()
            }
            _ => return text.to_owned(),
        }
    };
    if LEADING_COMMAND.is_match(text) {
        return text.to_owned();
    }
    if text.is_empty() {
        note
    } else {
        format!("{note}\n\n{text}")
    }
}

/// `manualResume`: a Resume (`manualContinuationOfRunId`) the provider takes as its own native
/// resume, unless the attempt is a steering restart of it, which runs the steer instead. The run
/// resumes only when no unsent message of the run it goes back to is sent in its place.
pub fn manual_resume(run: &Map<String, Value>, attempt: &Map<String, Value>) -> bool {
    run.contains_key("manualContinuationOfRunId") && text(attempt, "reason") != "steering_restart"
}

/// Whether the server looks at a turn's message itself before the turn starts: a message with no
/// attachments whose text opens with `/` after JavaScript's whitespace.
pub fn may_answer_itself(user_text: &str, attachments: &[Value]) -> bool {
    attachments.is_empty()
        && user_text
            .trim_start_matches(tern_server_wire::schema::is_js_whitespace)
            .starts_with('/')
}

/// The native thread an account command targets, with its instance: of the thread's own
/// provider threads with a native conversation (`native`, with their instances), the one the
/// latest earlier run used (`previous`, newest first, read only as far as needed), else the
/// thread's active one, else the run's. `(None, None)` when the one wanted has no native
/// conversation.
pub fn command_target(
    native: Vec<(String, String)>,
    previous: impl IntoIterator<Item = String>,
    active: Option<&str>,
    run_provider_thread: &str,
) -> (Option<String>, Option<String>) {
    let previous = previous
        .into_iter()
        .find(|id| native.iter().any(|(native_id, _)| native_id == id));
    let wanted = previous
        .or_else(|| active.map(str::to_owned))
        .unwrap_or_else(|| run_provider_thread.to_owned());
    native
        .into_iter()
        .find(|(id, _)| *id == wanted)
        .map_or((None, None), |(id, instance)| (Some(id), Some(instance)))
}

/// Whether a person sent the message, not an agent or a scheduled task: a provider's prompt
/// command (`tryHandlePromptCommand`) is told who sent it.
pub fn sent_by_person(message: &Map<String, Value>) -> bool {
    message["createdBy"] == "user" && message.get("scheduledTaskId").is_none()
}

/// What a starting run does with the side chat's context it carries (`sideChatHandoff`).
#[derive(Debug, Clone, PartialEq)]
pub enum SideChat {
    /// The run carries this context, or none.
    Carry(Option<Map<String, Value>>),
    /// A fresh run that no schedule started retires the context: these handoffs are superseded
    /// (`retired_side_chat`), and the run carries none.
    Retire(Vec<Map<String, Value>>),
}

/// The side chat's context the run carries, from the pending handoffs read for it (`carried`).
/// A run that is not fresh carries the first. A fresh session starts without it, and a fresh run
/// that no schedule started retires it; a schedule's fresh run is a side conversation, so the
/// thread's next turn still gets it. Whether a schedule started the run (`scheduled`) is asked
/// only of a fresh run with a context to retire.
pub fn side_chat<E>(
    run: &Map<String, Value>,
    carried: Vec<Map<String, Value>>,
    scheduled: impl FnOnce() -> Result<bool, E>,
) -> Result<SideChat, E> {
    if run.get("freshContext") != Some(&Value::Bool(true)) {
        return Ok(SideChat::Carry(carried.into_iter().next()));
    }
    if carried.is_empty() || scheduled()? {
        return Ok(SideChat::Carry(None));
    }
    Ok(SideChat::Retire(carried))
}

/// The side chat's context a turn the provider accepted delivered inline, as its handoff records
/// it: only when the turn carried the context and the running provider thread has a native one.
pub fn side_chat_delivered(
    side_chat_context: &str,
    handoff: Option<&Map<String, Value>>,
    running_thread: &Map<String, Value>,
) -> Option<Value> {
    if side_chat_context.is_empty() {
        return None;
    }
    let handoff = handoff?;
    let native_id = running_thread["nativeThreadRef"]["nativeId"].as_str()?;
    let delivery = json!({ "nativeThreadId": native_id, "status": "inline", "itemIds": [] });
    Some(Value::Object(schemas::with(
        handoff,
        &[
            ("toProviderThreadId", running_thread["id"].clone()),
            ("delivery", delivery),
        ],
        super::handoff::CONTEXT_HANDOFF_FIELDS,
    )))
}

/// Whether a session opened for a provider thread whose native thread broke starts fresh: it
/// was opened without the broken native id, rather than reused while live.
pub fn opens_fresh_session(provider_thread: &Map<String, Value>, opened_fresh: bool) -> bool {
    provider_thread["status"] == "error"
        && !provider_thread["nativeThreadRef"].is_null()
        && opened_fresh
}

/// What a failed `ResumeThread` reports.
#[derive(Debug, Clone, Copy)]
pub struct ResumeFailure<'a> {
    /// The adapter ran the request and it failed with the bridge's `FAILED` code: not a cancelled
    /// call, an unsupported operation or a lost adapter.
    pub failed: bool,
    /// Another process owns the native thread (`ProviderAdapterThreadInUseError`).
    pub thread_in_use: bool,
    /// The failure the adapter described (`providerFailure`).
    pub described: Option<&'a Value>,
    /// The error's data.
    pub data: Option<&'a Value>,
}

/// Whether a failed `ResumeThread` recovers in a fresh native session instead of failing the
/// turn. A reached usage limit, another process owning the native thread, an unresponsive
/// provider whose outcome is unknown (`outcomeUnknown`), a cancelled call, or a lost adapter must
/// not replace the session or mark the native thread broken.
pub fn recovers_resume_failure(failure: &ResumeFailure<'_>) -> bool {
    if !failure.failed || failure.thread_in_use {
        return false;
    }
    // A fresh session would meet the same limit, and leave the conversation's own behind.
    if failure
        .described
        .is_some_and(|described| described["class"] == "usage_limit")
    {
        return false;
    }
    !failure.data.is_some_and(outcome_unknown)
}
