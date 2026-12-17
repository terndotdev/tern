//! What a message that starts a run at once writes, ported from `Orchestrator.ts`'s
//! `dispatchMessage`: the provider thread the run goes to (`destination`, `hand_over`) and the
//! run's rows (`rows`), from the handoffs, transfers and points that `tern-server-threads`'
//! `turns::intake` reads and prepares in the command's transaction and hands in.
//!
//! What reads the store stays there: the pending fork and its source, a provider switch and its
//! points, whether an imported thread needs a handoff, a side chat's context, whether an agent's
//! message reaches a task it delegated, and a delegated wake's notice. What may still refuse the
//! message, and the sessions a switch or a fresh session releases, are decided in `admit`.

use serde_json::{Map, Value, json};

use super::intake::{
    WORKSPACE_PREPARATION_INPUT, item_with_sender, message_with_sender, notification_item,
    previous_work_started_at,
};
use super::schemas::{self, ordered};
use crate::threads::plan::Event;
use crate::threads::stop::SignalId;
use tern_server_projection_model::composer_context;

/// Where a run goes when no provider thread takes it yet.
pub struct Destination<'a> {
    pub instance: &'a str,
    pub driver: &'a str,
    pub thread_id: &'a str,
    pub ordinal: i64,
    pub now: &'a str,
    /// The thread is switching to `instance`.
    pub switching: bool,
    /// `ids::provider_session(instance, thread_id)`.
    pub session: &'a str,
    /// `ids::provider_thread(driver, "pending:<run>")`.
    pub pending: &'a str,
}

/// The provider thread the run goes to, with its id: `reused`, the conversation's or a switch's
/// target, moved to the selected instance with a session when switching (`ensuredProviderThread`)
/// or taking the run's ordinal, or else a new one the run reserves.
pub fn destination(
    reused: Option<Map<String, Value>>,
    to: &Destination<'_>,
) -> (String, Map<String, Value>) {
    match reused {
        Some(mut reused) if to.switching => {
            reused.insert("providerInstanceId".into(), json!(to.instance));
            if reused["providerSessionId"].is_null() {
                reused.insert("providerSessionId".into(), json!(to.session));
            }
            reused.insert("updatedAt".into(), json!(to.now));
            (reused["id"].as_str().unwrap_or_default().to_owned(), reused)
        }
        Some(mut reused) => {
            reused.insert("lastRunOrdinal".into(), json!(to.ordinal));
            reused.insert("updatedAt".into(), json!(to.now));
            (reused["id"].as_str().unwrap_or_default().to_owned(), reused)
        }
        None => {
            let payload = ordered(&[
                ("id", json!(to.pending)),
                ("driver", json!(to.driver)),
                ("providerInstanceId", json!(to.instance)),
                ("providerSessionId", json!(to.session)),
                ("appThreadId", json!(to.thread_id)),
                ("ownerNodeId", Value::Null),
                ("nativeThreadRef", Value::Null),
                ("nativeConversationHeadRef", Value::Null),
                ("status", json!("not_loaded")),
                ("firstRunOrdinal", json!(to.ordinal)),
                ("lastRunOrdinal", json!(to.ordinal)),
                ("handoffIds", json!([])),
                ("forkedFrom", Value::Null),
                ("createdAt", json!(to.now)),
                ("updatedAt", json!(to.now)),
            ]);
            (to.pending.to_owned(), payload)
        }
    }
}

/// The provider thread on the path that hands context over: active unless it failed, running
/// from its first ordinal to the run's, with the handoffs it takes (the fork's, the side
/// chat's, then a provider switch's) after the ones it had.
pub fn hand_over(
    provider_thread: &mut Map<String, Value>,
    ordinal: i64,
    handoffs: [Option<&Value>; 3],
    now: &str,
) {
    let status = if provider_thread["status"] == "error" {
        "error"
    } else {
        "active"
    };
    provider_thread.insert("status".into(), json!(status));
    if provider_thread
        .get("firstRunOrdinal")
        .is_none_or(Value::is_null)
    {
        provider_thread.insert("firstRunOrdinal".into(), json!(ordinal));
    }
    provider_thread.insert("lastRunOrdinal".into(), json!(ordinal));
    if let Some(Value::Array(ids)) = provider_thread.get_mut("handoffIds") {
        for handoff in handoffs.into_iter().flatten() {
            ids.push(handoff["id"].clone());
        }
    }
    provider_thread.insert("updatedAt".into(), json!(now));
}

/// The parts of the message the run's rows store.
pub struct BeginMessage<'a> {
    pub message_id: &'a str,
    pub created_by: &'a str,
    pub creation_source: &'a str,
    pub scheduled_task_id: Option<&'a str>,
    pub attachments: &'a [Value],
    pub sender_thread_id: Option<&'a str>,
    pub context: Option<&'a Value>,
    /// The workspace the run prepares before it starts.
    pub prepare: Option<&'a Value>,
    pub restart_continuation_of: Option<&'a str>,
    pub manual_continuation_of: Option<&'a str>,
    pub usage_limit_continuation_of: Option<&'a str>,
    pub fresh_context: bool,
}

/// The ids the run's rows take, as `IdAllocator` makes them.
pub struct BeginIds<'a> {
    /// The run's first attempt (`ids::run_attempt(run_id, 1)`).
    pub attempt: &'a str,
    /// Its root node (`ids::root_node`).
    pub root_node: &'a str,
    /// The thread's root checkpoint scope (`ids::root_scope`).
    pub scope: &'a str,
    /// The message's item (`ids::message_item`).
    pub message_item: &'a str,
    /// The workspace preparation's item (`ids::provider_item(driver, "workspace-preparation:<run>")`).
    pub preparation_item: &'a str,
    /// How the handoff's row is named (`ids::run_signal_item`).
    pub signal: SignalId,
}

/// A pending fork the run resolves, with its prepared handoff.
pub struct BeginFork<'a> {
    pub transfer: &'a Map<String, Value>,
    /// The run it forks from.
    pub source_run: &'a Map<String, Value>,
    /// The provider forks its own thread when the run starts; no handoff is written.
    pub native: bool,
    pub handoff: &'a Value,
}

/// A provider switch the run makes.
pub struct BeginSwitch<'a> {
    /// The runs its handoff covers, oldest first.
    pub covered: &'a [Map<String, Value>],
    /// Its prepared handoff, when it covers any.
    pub prepared: Option<SwitchHandoff<'a>>,
}

/// A switch's prepared handoff and the transfer it is consumed with.
pub struct SwitchHandoff<'a> {
    pub transfer_id: &'a Value,
    pub handoff: &'a Value,
    /// The latest run that reached a provider: its instance, and its point (`sourcePoint`).
    pub source_instance: &'a Value,
    pub source_point: Value,
    /// The latest run the target thread took, as a point, or null.
    pub base_point: Value,
}

/// What a run started from a message writes, as read and prepared for it.
pub struct Begin<'a> {
    pub thread_id: &'a str,
    pub run_id: &'a str,
    pub ordinal: i64,
    pub instance: &'a str,
    pub driver: &'a str,
    pub model_selection: &'a Value,
    pub cwd: &'a str,
    pub now: &'a str,
    pub message: BeginMessage<'a>,
    pub ids: BeginIds<'a>,
    /// The text the message stores: none for a Resume, a delegated wake's reports its tasks'.
    pub text: &'a str,
    /// The notice the message shows instead.
    pub notification: Option<&'a Value>,
    /// A delegated wake's `delegatedCompletion`.
    pub completion: Option<&'a Value>,
    /// The notice a delegated wake's item shows (`delegatedCompletionWakeNotification`).
    pub wake_notice: Option<Map<String, Value>>,
    /// The run continues the work of the run before it: a continuation, a wake, or an agent's
    /// message to a thread that runs a task it delegated.
    pub wakes: bool,
    /// The thread's runs, for when the work began (`wakeWorkStartedAt`).
    pub runs: &'a [Map<String, Value>],
    pub provider_thread_id: &'a str,
    /// As `destination` and `hand_over` left it.
    pub provider_thread: Map<String, Value>,
    /// A switch or a fork: the path that hands context over.
    pub handing_over: bool,
    pub side_chat: bool,
    /// An imported transcript's handoff, given to the first turn.
    pub legacy: Option<&'a Value>,
    pub fork: Option<BeginFork<'a>>,
    /// A side chat's pending fork with no source run: its parent's digest is its context.
    pub sourceless: Option<&'a Map<String, Value>>,
    /// What a side chat's parent did since the fork point.
    pub side_chat_handoff: Option<&'a Value>,
    pub switch: Option<BeginSwitch<'a>>,
    /// The pending fork a fresh session drops, superseded.
    pub superseded: Option<Map<String, Value>>,
    /// The model switch the message's item shows, when no handoff does.
    pub model_switch: Value,
}

/// What the handoff's row, ahead of the message, shows.
struct HandoffRow<'a> {
    begin_ids: &'a BeginIds<'a>,
    thread_id: &'a str,
    run_id: &'a str,
    instance: &'a str,
    model_selection: &'a Value,
    provider_thread_id: &'a str,
    now: &'a str,
    handoff: &'a Value,
    fork: Option<&'a BeginFork<'a>>,
    switch: Option<&'a BeginSwitch<'a>>,
}

/// The handoff's row: a fork's names its source run, a switch's the runs it covers, with the
/// instances and models they ran on.
fn handoff_row(row: &HandoffRow<'_>) -> Map<String, Value> {
    let (covered, title) = match (row.switch, row.fork) {
        (_, Some(fork)) => (std::slice::from_ref(fork.source_run), "Fork context"),
        (Some(switch), None) => (switch.covered, "Provider handoff"),
        (None, None) => (&[][..], "Provider handoff"),
    };
    let mut from_instances: Vec<Value> = Vec::new();
    let mut from_models: Vec<Value> = Vec::new();
    for run in covered {
        let instance = &run["providerInstanceId"];
        if !from_instances.contains(instance) {
            from_instances.push(instance.clone());
        }
        let selection = &run["modelSelection"];
        match from_models.iter().position(|model| {
            model["instanceId"] == selection["instanceId"] && model["model"] == selection["model"]
        }) {
            // A `Map` keeps the first key's place and the last value.
            Some(at) => from_models[at] = selection.clone(),
            None => from_models.push(selection.clone()),
        }
    }
    let handoff = row.handoff;
    ordered(&[
        (
            "id",
            json!((row.begin_ids.signal)(
                row.run_id,
                &format!(
                    "context-handoff:{}",
                    handoff["id"].as_str().unwrap_or_default()
                )
            )),
        ),
        ("threadId", json!(row.thread_id)),
        ("runId", json!(row.run_id)),
        ("nodeId", json!(row.begin_ids.root_node)),
        ("providerThreadId", json!(row.provider_thread_id)),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(0)),
        ("status", json!("completed")),
        ("title", json!(title)),
        ("startedAt", json!(row.now)),
        ("completedAt", json!(row.now)),
        ("updatedAt", json!(row.now)),
        ("type", json!("handoff")),
        ("contextHandoffId", handoff["id"].clone()),
        (
            "fromProviderThreadIds",
            handoff["fromProviderThreadIds"].clone(),
        ),
        ("toProviderThreadId", handoff["toProviderThreadId"].clone()),
        ("fromProviderInstanceIds", json!(from_instances)),
        ("toProviderInstanceId", json!(row.instance)),
        ("fromModelSelections", json!(from_models)),
        ("toModel", row.model_selection["model"].clone()),
        ("strategy", handoff["strategy"].clone()),
        ("summary", handoff["summaryText"].clone()),
    ])
}

/// The user message the run starts from, as stored before its sender and context.
fn message_row(
    message: &BeginMessage<'_>,
    thread_id: &str,
    run_id: &str,
    root_node_id: &str,
    text: &str,
    now: &str,
) -> Map<String, Value> {
    let mut sent = vec![
        ("createdBy", json!(message.created_by)),
        ("creationSource", json!(message.creation_source)),
    ];
    if let Some(task) = message.scheduled_task_id {
        sent.push(("scheduledTaskId", json!(task)));
        // A launch's message names the launch's model; any other names none, so it runs on the
        // thread's pick when it starts.
        if message.prepare.is_none() {
            sent.push(("followsThreadSelection", json!(true)));
        }
    }
    ordered(
        &[
            sent.as_slice(),
            &[
                ("id", json!(message.message_id)),
                ("threadId", json!(thread_id)),
                ("runId", json!(run_id)),
                ("nodeId", json!(root_node_id)),
                ("role", json!("user")),
                ("text", json!(text)),
                ("attachments", json!(message.attachments)),
                ("streaming", json!(false)),
                ("createdAt", json!(now)),
                ("updatedAt", json!(now)),
            ],
        ]
        .concat(),
    )
}

/// The events a run started from a message writes, in order: its fork transfer resolved, its
/// provider thread, the handoffs it takes and a switch's transfer, the run, a dropped fork, its
/// attempt, root node and checkpoint scope, the handoff's row, the message and its item, the
/// fork transfer consumed, and a preparing run's workspace item.
pub fn rows(begin: Begin<'_>) -> Vec<Event> {
    let Begin {
        thread_id,
        run_id,
        ordinal,
        instance,
        driver,
        model_selection,
        cwd,
        now,
        message,
        ids,
        text: stored_text,
        notification: stored_notification,
        completion,
        wake_notice,
        wakes,
        runs,
        provider_thread_id,
        provider_thread,
        handing_over,
        side_chat,
        legacy,
        fork,
        sourceless,
        side_chat_handoff,
        switch,
        superseded,
        model_switch,
    } = begin;
    let fresh = message.fresh_context;
    let root_node_id = ids.root_node;
    let fork_handoff = fork
        .as_ref()
        .filter(|fork| !fork.native)
        .map(|fork| fork.handoff);
    let switch_handoff = switch
        .as_ref()
        .and_then(|switch| switch.prepared.as_ref())
        .map(|prepared| prepared.handoff);
    let handoff = switch_handoff.or(fork_handoff);
    // `portableForkContext`: what the fork transfer resolves to.
    let fork_context = fork_handoff.or(side_chat_handoff.filter(|_| sourceless.is_some()));
    let instance_value = Some(instance.to_owned());
    let run_scoped = |kind: &'static str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.to_owned()),
        node_id: Some(root_node_id.to_owned()),
        provider_instance_id: instance_value.clone(),
        occurred_at: now.to_owned(),
        thread: None,
        payload,
        ..Event::default()
    };
    let run_event = |kind: &'static str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.to_owned()),
        provider_instance_id: instance_value.clone(),
        occurred_at: now.to_owned(),
        payload,
        ..Event::default()
    };
    // The fork transfer resolves to the handoff before the provider thread takes it.
    let resolving = match (&fork, sourceless) {
        (Some(fork), _) => Some((fork.transfer, fork.native)),
        (None, Some(transfer)) => Some((transfer, false)),
        (None, None) => None,
    };
    let fork_context_id = fork_context.map_or(Value::Null, |handoff| handoff["id"].clone());
    let fork_transfer = |status: &str| {
        resolving.and_then(|(transfer, native)| {
            let mut changes = vec![
                ("targetProviderInstanceId", json!(instance)),
                ("targetRunId", json!(run_id)),
                ("status", json!(status)),
                (
                    "resolution",
                    json!({
                        "strategy": "portable_context",
                        "contextHandoffId": fork_context_id,
                    }),
                ),
                ("error", Value::Null),
                ("updatedAt", json!(now)),
            ];
            if status == "consumed" {
                changes.push(("consumedAt", json!(now)));
            }
            if native {
                return (status == "resolved_portable").then(|| {
                    let mut payload = transfer.clone();
                    payload.insert("targetProviderInstanceId".into(), json!(instance));
                    payload.insert("targetRunId".into(), json!(run_id));
                    payload.insert("updatedAt".into(), json!(now));
                    run_event("context-transfer.updated", payload)
                });
            }
            let mut payload = transfer.clone();
            for (key, value) in changes {
                payload.insert(key.to_owned(), value);
            }
            Some(run_event("context-transfer.updated", payload))
        })
    };
    let mut events = Vec::new();
    events.extend(fork_transfer("resolved_portable"));
    events.push(Event {
        kind: "provider-thread.updated",
        thread_id: thread_id.to_owned(),
        // The path that hands context over names no driver.
        driver: (!handing_over).then(|| driver.to_owned()),
        provider_instance_id: instance_value.clone(),
        occurred_at: now.to_owned(),
        payload: provider_thread,
        ..Event::default()
    });
    for handoff in [legacy, fork_handoff, side_chat_handoff]
        .into_iter()
        .flatten()
    {
        events.push(run_event(
            "context-handoff.updated",
            handoff.as_object().cloned().unwrap_or_default(),
        ));
    }
    if let Some(prepared) = switch.as_ref().and_then(|switch| switch.prepared.as_ref()) {
        let resolution = if prepared.handoff["strategy"] == "full_thread_summary" {
            "portable_context"
        } else {
            "delta_context"
        };
        let transfer = ordered(&[
            ("id", prepared.transfer_id.clone()),
            ("type", json!("provider_handoff")),
            ("sourceThreadId", json!(thread_id)),
            ("targetThreadId", json!(thread_id)),
            ("sourcePoint", prepared.source_point.clone()),
            ("basePoint", prepared.base_point.clone()),
            ("sourceProviderInstanceId", prepared.source_instance.clone()),
            ("targetProviderInstanceId", json!(instance)),
            ("targetRunId", json!(run_id)),
            ("status", json!("consumed")),
            (
                "resolution",
                json!({ "strategy": resolution, "contextHandoffId": prepared.handoff["id"] }),
            ),
            ("createdBy", json!(message.created_by)),
            ("error", Value::Null),
            ("createdAt", json!(now)),
            ("updatedAt", json!(now)),
            ("consumedAt", json!(now)),
        ]);
        events.push(run_event("context-transfer.created", transfer));
        events.push(run_event(
            "context-handoff.updated",
            prepared.handoff.as_object().cloned().unwrap_or_default(),
        ));
    }
    let mut run = ordered(&[
        ("id", json!(run_id)),
        ("threadId", json!(thread_id)),
        ("ordinal", json!(ordinal)),
        ("providerInstanceId", json!(instance)),
        ("modelSelection", model_selection.clone()),
        ("providerThreadId", json!(provider_thread_id)),
        ("userMessageId", json!(message.message_id)),
        ("rootNodeId", json!(root_node_id)),
        ("activeAttemptId", json!(ids.attempt)),
        (
            "status",
            json!(if message.prepare.is_some() {
                "preparing"
            } else {
                "starting"
            }),
        ),
        ("queuePosition", Value::Null),
        ("requestedAt", json!(now)),
        ("startedAt", Value::Null),
        ("completedAt", Value::Null),
        ("checkpointId", Value::Null),
        (
            "contextHandoffId",
            handoff
                .or(legacy)
                .map_or(Value::Null, |handoff| handoff["id"].clone()),
        ),
        (
            "workspacePreparation",
            message.prepare.cloned().unwrap_or(Value::Null),
        ),
    ]);
    if message.prepare.is_none() {
        run.shift_remove("workspacePreparation");
    }
    // `wakeWorkStartedAt`: a continuation, such as the wake run of background work, counts its
    // work from when the run before it started, and so does an agent's message to a thread that
    // runs a task it delegated.
    let mut changes = Vec::new();
    if let Some(source) = message.restart_continuation_of {
        changes.push(("restartContinuationOfRunId", json!(source)));
    }
    if let Some(source) = message.manual_continuation_of {
        changes.push(("manualContinuationOfRunId", json!(source)));
    }
    if let Some(source) = message.usage_limit_continuation_of {
        changes.push(("usageLimitContinuationOfRunId", json!(source)));
    }
    if wakes && let Some(started) = previous_work_started_at(runs) {
        changes.push(("workStartedAt", started));
    }
    if !changes.is_empty() {
        run = schemas::with(&run, &changes, schemas::RUN);
    }
    if fresh {
        run = schemas::with(&run, &[("freshContext", json!(true))], schemas::RUN);
    }
    events.push(run_scoped("run.created", run));
    if let Some(superseded) = superseded {
        events.push(run_event("context-transfer.updated", superseded));
    }
    events.push(run_scoped(
        "run-attempt.created",
        ordered(&[
            ("id", json!(ids.attempt)),
            ("runId", json!(run_id)),
            ("attemptOrdinal", json!(1)),
            ("rootNodeId", json!(root_node_id)),
            ("providerInstanceId", json!(instance)),
            ("providerThreadId", json!(provider_thread_id)),
            ("providerTurnId", Value::Null),
            ("reason", json!("initial")),
            ("status", json!("pending")),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
        ]),
    ));
    events.push(run_scoped(
        "node.updated",
        ordered(&[
            ("id", json!(root_node_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("parentNodeId", Value::Null),
            ("rootNodeId", json!(root_node_id)),
            ("kind", json!("root_turn")),
            ("status", json!("pending")),
            ("countsForRun", json!(true)),
            ("providerThreadId", json!(provider_thread_id)),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("runtimeRequestId", Value::Null),
            (
                "checkpointScopeId",
                // A preparing run gets its scope when its workspace is ready.
                if message.prepare.is_some() {
                    Value::Null
                } else {
                    json!(ids.scope)
                },
            ),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
        ]),
    ));
    if message.prepare.is_none() {
        events.push(run_scoped(
            "checkpoint-scope.created",
            ordered(&[
                ("id", json!(ids.scope)),
                ("threadId", json!(thread_id)),
                ("runId", json!(run_id)),
                ("nodeId", json!(root_node_id)),
                ("parentScopeId", Value::Null),
                ("providerThreadId", json!(provider_thread_id)),
                ("kind", json!("root_run")),
                ("ordinalWithinParent", json!(0)),
                ("advancesAppRunCount", json!(true)),
                ("cwd", json!(cwd)),
                ("createdAt", json!(now)),
            ]),
        ));
    }
    // A side chat's "Context from" divider already marks its copied context.
    if let Some(handoff) = handoff.filter(|_| !side_chat || switch.is_some()) {
        events.push(run_scoped(
            "turn-item.updated",
            handoff_row(&HandoffRow {
                begin_ids: &ids,
                thread_id,
                run_id,
                instance,
                model_selection,
                provider_thread_id,
                now,
                handoff,
                fork: fork.as_ref(),
                switch: switch.as_ref(),
            }),
        ));
    }
    events.push(run_scoped(
        "message.updated",
        message_row(&message, thread_id, run_id, root_node_id, stored_text, now),
    ));
    let sender = message.sender_thread_id.map(|sender| json!(sender));
    if let Some(stored) = events.last_mut() {
        message_with_sender(&mut stored.payload, sender.as_ref());
        composer_context::insert(&mut stored.payload, message.context);
    }
    if let Some(completion) = completion
        && let Some(stored) = events.last_mut()
    {
        // The schema writes it last.
        stored
            .payload
            .insert("delegatedCompletion".into(), completion.clone());
    }
    if let Some(notification) = stored_notification
        && let Some(stored) = events.last_mut()
    {
        // The schema writes it first.
        stored
            .payload
            .shift_insert(0, "notification".into(), notification.clone());
    }
    let mut item = ordered(&[
        ("id", json!(ids.message_item)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(root_node_id)),
        ("providerThreadId", json!(provider_thread_id)),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        // `normalizeEvents` gives it its place in the run's range.
        ("ordinal", json!(0)),
        ("status", json!("completed")),
        ("title", Value::Null),
        ("startedAt", json!(now)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("createdBy", json!(message.created_by)),
        ("creationSource", json!(message.creation_source)),
        ("type", json!("user_message")),
        ("messageId", json!(message.message_id)),
        (
            "scheduledTaskId",
            message
                .scheduled_task_id
                .map_or(Value::Null, |task| json!(task)),
        ),
        (
            "freshContext",
            if fresh { json!(true) } else { Value::Null },
        ),
        ("inputIntent", json!("turn_start")),
        ("text", json!(stored_text)),
        ("attachments", json!(message.attachments)),
        (
            "modelSwitch",
            if handoff.is_some() {
                Value::Null
            } else {
                model_switch
            },
        ),
    ]);
    for key in ["scheduledTaskId", "freshContext", "modelSwitch"] {
        if item.get(key).is_some_and(Value::is_null) {
            item.shift_remove(key);
        }
    }
    item_with_sender(&mut item, sender.as_ref());
    composer_context::insert(&mut item, message.context);
    // `notificationTurnItem`: an automatic message's item shows its notice instead.
    if let Some(Value::Object(notification)) = stored_notification {
        notification_item(&mut item, notification);
    }
    if let Some(notice) = &wake_notice {
        notification_item(&mut item, notice);
    }
    events.push(run_scoped("turn-item.updated", item));
    // The fork's transfer is consumed with the message that carried it.
    events.extend(fork_transfer("consumed"));
    if message.prepare.is_some() {
        events.push(run_scoped(
            "turn-item.updated",
            ordered(&[
                ("id", json!(ids.preparation_item)),
                ("threadId", json!(thread_id)),
                ("runId", json!(run_id)),
                ("nodeId", json!(root_node_id)),
                ("providerThreadId", json!(provider_thread_id)),
                ("providerTurnId", Value::Null),
                ("nativeItemRef", Value::Null),
                ("parentItemId", Value::Null),
                ("ordinal", json!(0)),
                ("status", json!("running")),
                ("title", json!(WORKSPACE_PREPARATION_INPUT)),
                ("startedAt", json!(now)),
                ("completedAt", Value::Null),
                ("updatedAt", json!(now)),
                ("type", json!("command_execution")),
                ("input", json!(WORKSPACE_PREPARATION_INPUT)),
            ]),
        ));
    }
    events
}
