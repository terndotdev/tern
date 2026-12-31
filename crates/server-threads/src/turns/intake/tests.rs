//! How an agent's message joins a thread whose run is under way (#531): a report another thread
//! queued reaches a turn that runs and takes a steer as it runs, and waits anywhere else.

use serde_json::json;

use super::*;
use crate::db::Database;

const AT: &str = "2026-12-10T16:00:00.000Z";
pub(crate) const COORDINATOR: &str = "coordinator";
const WORKER: &str = "worker";

/// A provider that steers a running turn as it runs, as Claude, Codex and Antigravity 1.5 do.
pub(crate) fn steers() -> Value {
    json!({
        "supportsInterrupt": true,
        "supportsActiveSteering": true,
        "supportsSteeringByInterruptRestart": true,
        "supportsQueuedMessages": true,
    })
}

/// A provider that can only stop its turn and start it again with the message, as an ACP agent
/// that does not steer with a prompt.
fn restarts() -> Value {
    json!({
        "supportsInterrupt": true,
        "supportsActiveSteering": false,
        "supportsSteeringByInterruptRestart": true,
        "supportsQueuedMessages": true,
    })
}

pub(crate) struct Claude;

impl Providers for Claude {
    fn driver(&self, _: &str) -> Result<String, String> {
        Ok("claudeAgent".to_owned())
    }
}

pub(crate) struct Thread {
    _dir: tempfile::TempDir,
    pub(crate) db: Database,
}

/// The coordinator's thread with run `r1` in `run_status`, whose root provider turn is
/// `turn_status`, on a session whose turns can do `turns`.
pub(crate) fn coordinator(turns: Value, run_status: &str, turn_status: &str) -> Thread {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let selection = json!({ "instanceId": "claude", "model": "claude-opus" });
    let thread = json!({
        "createdBy": "user", "creationSource": "web", "id": COORDINATOR, "projectId": "p",
        "title": "Coordinator", "providerInstanceId": "claude", "modelSelection": selection,
        "runtimeMode": "full-access", "interactionMode": "default", "branch": null,
        "worktreePath": null, "pullRequests": [], "activeProviderThreadId": "pt",
        "lineage": { "parentThreadId": null, "relationshipToParent": null, "rootThreadId": COORDINATOR },
        "forkedFrom": null, "createdAt": AT, "updatedAt": AT, "archivedAt": null,
        "settledOverride": null, "settledAt": null, "snoozedUntil": null, "snoozedAt": null,
        "lastVisitedAt": null, "deletedAt": null,
    });
    let provider_thread = json!({
        "id": "pt", "driver": "claudeAgent", "providerInstanceId": "claude",
        "providerSessionId": "s", "appThreadId": COORDINATOR, "ownerNodeId": null,
        "nativeThreadRef": { "driver": "claudeAgent", "nativeId": "native", "strength": "strong" },
        "nativeConversationHeadRef": null, "status": "running", "firstRunOrdinal": 1,
        "lastRunOrdinal": 1, "handoffIds": [], "forkedFrom": null, "pendingBackgroundTasks": [],
        "contextUsage": null, "nativeMetadata": null, "goal": null, "createdAt": AT, "updatedAt": AT,
    });
    let session = json!({
        "id": "s", "threadId": COORDINATOR, "providerInstanceId": "claude", "status": "running",
        "capabilities": { "turns": turns },
    });
    let started = (run_status != "starting").then_some(AT);
    let run = json!({
        "id": "r1", "threadId": COORDINATOR, "ordinal": 1, "providerInstanceId": "claude",
        "modelSelection": selection, "providerThreadId": "pt", "userMessageId": "m1",
        "rootNodeId": "n1", "activeAttemptId": "a1", "status": run_status, "queuePosition": null,
        "requestedAt": AT, "startedAt": started, "completedAt": null, "checkpointId": null,
        "contextHandoffId": null,
    });
    let attempt = json!({
        "id": "a1", "runId": "r1", "attemptOrdinal": 1, "rootNodeId": "n1",
        "providerInstanceId": "claude", "providerThreadId": "pt", "providerTurnId": "turn",
        "reason": "initial", "status": run_status, "startedAt": started, "completedAt": null,
        "startedModes": { "runtimeMode": "full-access", "interactionMode": "default" },
    });
    let node = json!({
        "id": "n1", "threadId": COORDINATOR, "runId": "r1", "parentNodeId": null,
        "rootNodeId": "n1", "kind": "root", "providerInstanceId": "claude",
        "providerThreadId": "pt", "providerTurnId": "turn", "checkpointScopeId": null,
        "status": run_status, "startedAt": started, "completedAt": null,
    });
    let provider_turn = json!({
        "id": "turn", "threadId": COORDINATOR, "providerThreadId": "pt", "nodeId": "n1",
        "runAttemptId": "a1", "ordinal": 1, "status": turn_status, "startedAt": started,
        "completedAt": null,
    });
    let message = json!({
        "id": "m1", "threadId": COORDINATOR, "runId": "r1", "nodeId": "n1", "role": "user",
        "text": "Wait for the worker's report, then merge.", "attachments": [],
        "streaming": false, "createdBy": "user", "creationSource": "web",
        "createdAt": AT, "updatedAt": AT,
    });
    let root = dir.path().display().to_string();
    db.write(|tx| {
        tx.execute(
            "INSERT INTO projection_projects (project_id, title, workspace_root, scripts_json, \
             created_at, updated_at, auto_pull, has_custom_title, tracked_folders_json) \
             VALUES ('p', 'Project', ?1, '[]', ?2, ?2, 0, 0, '[]')",
            rusqlite::params![root, AT],
        )?;
        thread::write(tx, thread.as_object().unwrap())?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads \
             (provider_thread_id, thread_id, provider, provider_session_id, owner_node_id, \
              status, updated_at, payload_json, provider_instance_id) \
             VALUES ('pt', ?1, 'claudeAgent', 's', NULL, 'running', ?2, ?3, 'claude')",
            rusqlite::params![COORDINATOR, AT, provider_thread.to_string()],
        )?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_provider_sessions \
             (provider_session_id, thread_id, provider, status, updated_at, payload_json, \
              driver, provider_instance_id) \
             VALUES ('s', ?1, 'claudeAgent', 'running', ?2, ?3, 'claudeAgent', 'claude')",
            rusqlite::params![COORDINATOR, AT, session.to_string()],
        )?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, provider, \
             provider_thread_id, status, requested_at, completed_at, payload_json, \
             provider_instance_id) \
             VALUES ('r1', ?1, 1, 'claudeAgent', 'pt', ?2, ?3, NULL, ?4, 'claude')",
            rusqlite::params![COORDINATOR, run_status, AT, run.to_string()],
        )?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_run_attempts (attempt_id, thread_id, run_id, \
             attempt_ordinal, root_node_id, provider, provider_thread_id, provider_turn_id, \
             status, payload_json, provider_instance_id) \
             VALUES ('a1', ?1, 'r1', 1, 'n1', 'claudeAgent', 'pt', 'turn', ?2, ?3, 'claude')",
            rusqlite::params![COORDINATOR, run_status, attempt.to_string()],
        )?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_nodes (node_id, thread_id, run_id, \
             parent_node_id, root_node_id, kind, status, provider_thread_id, provider_turn_id, \
             started_at, payload_json) \
             VALUES ('n1', ?1, 'r1', NULL, 'n1', 'root', ?2, 'pt', 'turn', ?3, ?4)",
            rusqlite::params![COORDINATOR, run_status, started, node.to_string()],
        )?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_provider_turns (provider_turn_id, thread_id, \
             provider_thread_id, node_id, run_attempt_id, ordinal, status, started_at, \
             payload_json) \
             VALUES ('turn', ?1, 'pt', 'n1', 'a1', 1, ?2, ?3, ?4)",
            rusqlite::params![COORDINATOR, turn_status, started, provider_turn.to_string()],
        )?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_messages (message_id, thread_id, run_id, \
             node_id, role, streaming, created_at, updated_at, payload_json) \
             VALUES ('m1', ?1, 'r1', 'n1', 'user', 0, ?2, ?2, ?3)",
            rusqlite::params![COORDINATOR, AT, message.to_string()],
        )?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();
    Thread { _dir: dir, db }
}

impl Thread {
    /// Queues `text` as run `ordinal`, sent by `sender` (an agent's thread, or a person when
    /// `None`), held when `held`.
    pub(crate) fn queued(&self, ordinal: i64, sender: Option<&str>, held: bool) {
        let (run_id, message_id) = (format!("r{ordinal}"), format!("m{ordinal}"));
        let mut run = json!({
            "id": run_id, "threadId": COORDINATOR, "ordinal": ordinal,
            "providerInstanceId": "claude",
            "modelSelection": { "instanceId": "claude", "model": "claude-opus" },
            "providerThreadId": "pt", "userMessageId": message_id,
            "rootNodeId": format!("n{ordinal}"), "activeAttemptId": format!("a{ordinal}"),
            "status": "queued", "queuePosition": ordinal, "requestedAt": AT, "startedAt": null,
            "completedAt": null, "checkpointId": null, "contextHandoffId": null,
        });
        if held {
            run["queueHeld"] = json!(true);
        }
        let mut message = json!({
            "id": message_id, "threadId": COORDINATOR, "runId": run_id,
            "nodeId": format!("n{ordinal}"), "role": "user", "text": format!("Queued {ordinal}"),
            "attachments": [], "streaming": false, "createdBy": "user", "creationSource": "web",
            "createdAt": AT, "updatedAt": AT,
        });
        if let Some(sender) = sender {
            run["explicitQueue"] = json!(true);
            message["createdBy"] = json!("agent");
            message["creationSource"] = json!("mcp");
            message["senderThreadId"] = json!(sender);
        }
        let attempt = json!({
            "id": format!("a{ordinal}"), "runId": run_id, "attemptOrdinal": 1,
            "rootNodeId": format!("n{ordinal}"), "providerInstanceId": "claude",
            "providerThreadId": "pt", "providerTurnId": null, "reason": "initial",
            "status": "pending", "startedAt": null, "completedAt": null,
        });
        let node = json!({
            "id": format!("n{ordinal}"), "threadId": COORDINATOR, "runId": run_id,
            "parentNodeId": null, "rootNodeId": format!("n{ordinal}"), "kind": "root_turn",
            "status": "pending", "countsForRun": true, "providerThreadId": "pt",
            "providerTurnId": null, "nativeItemRef": null, "runtimeRequestId": null,
            "checkpointScopeId": null, "startedAt": null, "completedAt": null,
        });
        self.db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_run_attempts (attempt_id, \
                     thread_id, run_id, attempt_ordinal, root_node_id, provider, \
                     provider_thread_id, status, payload_json, provider_instance_id) \
                     VALUES (?1, ?2, ?3, 1, ?4, 'claudeAgent', 'pt', 'pending', ?5, 'claude')",
                    rusqlite::params![
                        format!("a{ordinal}"),
                        COORDINATOR,
                        run_id,
                        format!("n{ordinal}"),
                        attempt.to_string()
                    ],
                )?;
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_nodes (node_id, thread_id, run_id, \
                     root_node_id, kind, status, provider_thread_id, payload_json) \
                     VALUES (?1, ?2, ?3, ?1, 'root_turn', 'pending', 'pt', ?4)",
                    rusqlite::params![format!("n{ordinal}"), COORDINATOR, run_id, node.to_string()],
                )?;
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, \
                     provider, provider_thread_id, status, requested_at, completed_at, \
                     payload_json, provider_instance_id) \
                     VALUES (?1, ?2, ?3, 'claudeAgent', 'pt', 'queued', ?4, NULL, ?5, 'claude')",
                    rusqlite::params![run_id, COORDINATOR, ordinal, AT, run.to_string()],
                )?;
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_messages (message_id, thread_id, \
                     run_id, node_id, role, streaming, created_at, updated_at, payload_json) \
                     VALUES (?1, ?2, ?3, ?4, 'user', 0, ?5, ?5, ?6)",
                    rusqlite::params![
                        message_id,
                        COORDINATOR,
                        run_id,
                        format!("n{ordinal}"),
                        AT,
                        message.to_string()
                    ],
                )?;
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
    }

    /// Queues an automatic message as run `ordinal`, on `model`, with the `fields` its kind
    /// stores.
    pub(crate) fn queued_automatic(&self, ordinal: i64, model: &str, fields: &Value) {
        self.queued(ordinal, None, false);
        self.db
            .write(|tx| {
                tx.execute(
                    "UPDATE orchestration_v2_projection_messages \
                     SET payload_json = json_patch(payload_json, ?1) WHERE message_id = ?2",
                    rusqlite::params![fields.to_string(), format!("m{ordinal}")],
                )?;
                tx.execute(
                    "UPDATE orchestration_v2_projection_runs \
                     SET payload_json = json_set(payload_json, '$.modelSelection.model', ?1) \
                     WHERE run_id = ?2",
                    rusqlite::params![model, format!("r{ordinal}")],
                )
            })
            .unwrap();
    }

    /// Stop asked the run to end (`run_interrupt_request`).
    pub(crate) fn stopping(&self) {
        let item = json!({
            "id": "stop", "threadId": COORDINATOR, "runId": "r1", "nodeId": "n1",
            "type": "run_interrupt_request", "status": "completed", "ordinal": 2,
        });
        self.db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, \
                     thread_id, run_id, node_id, provider_thread_id, provider_turn_id, \
                     parent_item_id, type, status, ordinal, updated_at, payload_json) \
                     VALUES ('stop', ?1, 'r1', 'n1', 'pt', NULL, NULL, \
                             'run_interrupt_request', 'completed', 2, ?2, ?3)",
                    rusqlite::params![COORDINATOR, AT, item.to_string()],
                )?;
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
    }

    /// What `send` is decided to do.
    pub(crate) fn plan(&self, send: &Value) -> Result<Plan, Refusal> {
        let message = decode_message(send.as_object().unwrap())
            .unwrap_or_else(|why| panic!("the send does not decode: {why:?}"));
        self.db
            .read(|tx| {
                super::message(
                    tx,
                    COORDINATOR,
                    send["commandId"].as_str().unwrap_or("c"),
                    &message,
                    &Claude,
                    0,
                )
            })
            .unwrap()
    }

    /// How `send` joins the thread: `steered` into `r1`'s turn, `queued` behind it (`held` when
    /// it waits for a person), or `parked` until the turn runs.
    fn delivery(&self, send: &Value) -> &'static str {
        let plan = match self.plan(send) {
            Ok(plan) => plan,
            Err(Refusal::Dispatch(why) | Refusal::NotApplied(why)) => panic!("refused: {why}"),
            Err(_) => panic!("refused"),
        };
        // Only a person's message releases the queue a Stop held.
        let released = plan.events.iter().any(|event| {
            event.kind == "run.updated"
                && event.payload.get("queueHeld") == Some(&json!(false))
                && event.payload.get("id") != Some(&json!("r1"))
        });
        assert!(!released, "an agent's message released the held queue");
        let created = plan
            .events
            .iter()
            .find(|event| event.kind == "run.created")
            .map(|event| &event.payload);
        if let Some(run) = created {
            assert_eq!(run["status"], "queued");
            return match (
                run.get("steerWhenReadyRunId"),
                run.get("queueHeld") == Some(&json!(true)),
            ) {
                (Some(_), _) => "parked",
                (None, true) => "held",
                (None, false) => "queued",
            };
        }
        let steered = plan.events.iter().any(|event| {
            event.kind == "turn-item.updated"
                && event.payload["type"] == "user_message"
                && event.payload["runId"] == "r1"
                && event.payload["inputIntent"] == "steer"
        });
        assert!(steered, "the message neither queued nor steered");
        "steered"
    }
}

/// What `tern_thread_send` dispatches for `mode` (`auto` or `queue`) from `sender`.
pub(crate) fn agent_send(mode: &str, sender: &str, id: &str) -> Value {
    let mut send = json!({
        "type": "message.dispatch",
        "commandId": format!("command:{id}"),
        "threadId": COORDINATOR,
        "messageId": id,
        "senderThreadId": sender,
        "text": "[report] The PR merged.",
        "attachments": [],
        "createdBy": "agent",
        "creationSource": "mcp",
    });
    match mode {
        "auto" => {
            send["dispatchMode"] = json!({ "type": "steer_active", "targetRunId": "r1" });
            send["deliveryIntent"] = json!("auto");
        }
        _ => {
            send["dispatchMode"] = json!({ "type": "queue_after_active" });
            send["explicitQueue"] = json!(true);
        }
    }
    send
}

#[test]
fn a_report_another_agent_queued_reaches_the_turn_waiting_for_it() {
    let thread = coordinator(steers(), "running", "running");
    assert_eq!(
        thread.delivery(&agent_send("queue", WORKER, "m9")),
        "steered"
    );
    // An automatic send steers, as it did.
    assert_eq!(
        thread.delivery(&agent_send("auto", WORKER, "m9")),
        "steered"
    );
}

#[test]
fn a_held_queue_keeps_a_persons_drafts_and_lets_an_agents_report_through() {
    let thread = coordinator(steers(), "running", "running");
    thread.queued(2, None, true);
    assert_eq!(
        thread.delivery(&agent_send("queue", WORKER, "m9")),
        "steered"
    );
    assert_eq!(
        thread.delivery(&agent_send("auto", WORKER, "m9")),
        "steered"
    );
}

#[test]
fn reports_in_a_row_keep_their_order_behind_one_still_queued() {
    let thread = coordinator(steers(), "running", "running");
    // The worker's earlier report still waits, held by a Stop or queued before #531.
    thread.queued(2, Some(WORKER), true);
    assert_eq!(thread.delivery(&agent_send("queue", WORKER, "m9")), "held");
    // Another agent's report does not wait for it.
    assert_eq!(
        thread.delivery(&agent_send("queue", "reviewer", "m9")),
        "steered"
    );
}

#[test]
fn a_report_never_stops_or_restarts_a_turn() {
    // A provider that can only restart its turn takes the report after it.
    let thread = coordinator(restarts(), "running", "running");
    assert_eq!(
        thread.delivery(&agent_send("queue", WORKER, "m9")),
        "queued"
    );
    assert_eq!(thread.delivery(&agent_send("auto", WORKER, "m9")), "queued");
    // A run Stop is ending takes it as its own turn.
    let stopping = coordinator(steers(), "running", "running");
    stopping.stopping();
    assert_eq!(
        stopping.delivery(&agent_send("queue", WORKER, "m9")),
        "queued"
    );
}

#[test]
fn a_report_waits_for_a_turn_that_has_not_started_or_already_ended() {
    // The run is still preparing its turn: the report queues rather than parks.
    let starting = coordinator(steers(), "starting", "pending");
    assert_eq!(
        starting.delivery(&agent_send("queue", WORKER, "m9")),
        "queued"
    );
    // The run's turn ended: the queue starts once the run settles.
    let ended = coordinator(steers(), "running", "completed");
    assert_eq!(ended.delivery(&agent_send("queue", WORKER, "m9")), "queued");
    assert_eq!(ended.delivery(&agent_send("auto", WORKER, "m9")), "queued");
}

#[test]
fn only_another_agents_report_skips_the_queue() {
    let thread = coordinator(steers(), "running", "running");
    // An agent queueing to its own thread asks for its next turn.
    assert_eq!(
        thread.delivery(&agent_send("queue", COORDINATOR, "m9")),
        "queued"
    );
    // A person's queued message waits for the turn, as the composer's queue does.
    let mut person = agent_send("queue", WORKER, "m9");
    let object = person.as_object_mut().unwrap();
    object.remove("senderThreadId");
    object.insert("createdBy".into(), json!("user"));
    object.insert("creationSource".into(), json!("web"));
    assert_eq!(thread.delivery(&person), "queued");
}

/// The automatic messages a queue can hold, as they are stored.
pub(crate) fn automatic_messages() -> [(&'static str, Value); 4] {
    [
        (
            "a pull request watch's wake",
            json!({
                "createdBy": "agent", "creationSource": "server",
                "notification": {
                    "source": { "kind": "monitor" }, "outcome": "failed", "summary": "Checks failed",
                },
            }),
        ),
        (
            "a background task's wake",
            json!({
                "createdBy": "agent", "creationSource": "provider", "followsThreadSelection": true,
                "notification": {
                    "source": { "kind": "background_command" }, "outcome": "completed",
                    "summary": "The build finished",
                },
            }),
        ),
        (
            "a scheduled task's prompt",
            json!({ "scheduledTaskId": "task", "followsThreadSelection": true }),
        ),
        (
            "a delegated task's wake",
            json!({
                "createdBy": "agent", "creationSource": "server",
                "delegatedCompletion": { "parentRunId": "r1", "generation": 1, "taskIds": ["t"] },
            }),
        ),
    ]
}

/// What the composer's queue sends.
fn person_queues(id: &str) -> Value {
    json!({
        "type": "message.dispatch", "commandId": format!("command:{id}"),
        "threadId": COORDINATOR, "messageId": id, "text": "Then update the docs.",
        "attachments": [], "createdBy": "user", "creationSource": "web",
        "dispatchMode": { "type": "queue_after_active" },
    })
}

#[test]
fn a_message_queues_last_behind_an_automatic_one() {
    for (kind, fields) in automatic_messages() {
        let thread = coordinator(restarts(), "running", "running");
        // The thread moved to another model since: the automatic message follows it.
        thread.queued_automatic(2, "claude-sonnet", &fields);
        for send in [person_queues("m9"), agent_send("queue", WORKER, "m9")] {
            let plan = thread
                .plan(&send)
                .unwrap_or_else(|why| panic!("{kind}: {why:?}"));
            let run = &plan
                .events
                .iter()
                .find(|event| event.kind == "run.created")
                .unwrap_or_else(|| panic!("{kind}: the message did not queue"))
                .payload;
            assert_eq!(run["status"], "queued", "{kind}");
            assert_eq!(run["queuePosition"], 3, "{kind}");
            assert_eq!(run["modelSelection"]["model"], "claude-opus", "{kind}");
        }
    }
}

#[test]
fn a_queue_that_ends_on_another_model_still_refuses_a_message() {
    let thread = coordinator(steers(), "running", "running");
    let [(_, wake), ..] = automatic_messages();
    // Someone chose this message's model, which the wake behind it does not undo.
    thread.queued_automatic(2, "claude-sonnet", &json!({}));
    thread.queued_automatic(3, "claude-opus", &wake);
    let Err(Refusal::NotApplied(why)) = thread.plan(&person_queues("m9")) else {
        panic!("a message queued behind another model");
    };
    assert!(why.contains("behind a run on another model"), "{why}");
}

#[test]
fn a_steer_reaches_the_turn_and_leaves_a_queued_automatic_message_alone() {
    for (kind, fields) in automatic_messages() {
        let thread = coordinator(steers(), "running", "running");
        thread.queued_automatic(2, "claude-opus", &fields);
        let mut steer = person_queues("m9");
        steer["dispatchMode"] = json!({ "type": "steer_active", "targetRunId": "r1" });
        steer["deliveryIntent"] = json!("steer");
        assert_eq!(thread.delivery(&steer), "steered", "{kind}");
        let plan = thread.plan(&steer).unwrap();
        assert!(
            plan.events.iter().all(|event| {
                event.run_id.as_deref() != Some("r2")
                    && event.payload.get("id") != Some(&json!("m2"))
            }),
            "{kind}: the steer changed the queued message"
        );
    }
}

#[test]
fn completed_targets_keep_sends_and_stop_distinguishes_explicit_steers() {
    for intent in ["auto", "steer", "restart"] {
        let mut send = agent_send("auto", WORKER, "late");
        send["deliveryIntent"] = json!(intent);
        for (run, turn) in [
            ("completed", "completed"),
            ("running", "completed"),
            ("waiting", "completed"),
        ] {
            let thread = coordinator(steers(), run, turn);
            let plan = thread.plan(&send).unwrap();
            assert!(
                plan.events
                    .iter()
                    .any(|e| e.kind == "run.created" && e.payload["userMessageId"] == "late")
            );
            assert!(
                !plan
                    .effects
                    .iter()
                    .any(|e| e.request["type"] == "provider-turn.steer")
            );
        }
        let thread = coordinator(steers(), "running", "running");
        thread.stopping();
        if intent == "steer" {
            assert!(
                matches!(thread.plan(&send),Err(Refusal::Dispatch(error)) if error.contains("stopping"))
            );
        } else {
            assert_eq!(thread.delivery(&send), "queued");
        }
    }
}

#[test]
fn auto_keeps_an_agents_earlier_implicit_send_ahead_of_it() {
    let thread = coordinator(steers(), "running", "running");
    thread.queued(2, Some(WORKER), false);
    let send = agent_send("auto", WORKER, "later");
    assert_eq!(thread.delivery(&send), "steered");
    thread.db.write(|tx| tx.execute(
        "UPDATE orchestration_v2_projection_runs SET payload_json=json_remove(payload_json,'$.explicitQueue') WHERE run_id='r2'",[]
    )).unwrap();
    assert_eq!(thread.delivery(&send), "queued");
    assert_eq!(
        thread.delivery(&agent_send("auto", "other", "another")),
        "steered"
    );
}

/// A Git that hung kept a new conversation at "Working" for good (#1793).
#[test]
fn a_git_that_never_ends_holds_a_conversation_up_only_so_long() {
    let mut stuck;
    if cfg!(windows) {
        stuck = std::process::Command::new("ping");
        stuck.args(["-n", "60", "127.0.0.1"]);
    } else {
        stuck = std::process::Command::new("sleep");
        stuck.arg("60");
    }
    let started = std::time::Instant::now();
    assert!(finds_repository(
        stuck,
        std::time::Duration::from_millis(100)
    ));
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
}
