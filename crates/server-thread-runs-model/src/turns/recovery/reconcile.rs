//! The events recovery's reconcile (`reconcileProjection`) builds for one thread from the records
//! it read (`Projection`) and the few it reads on the way: which runs were under way
//! (`under_way`), how the thread's pending requests end (`requests`), which runs never reached
//! the provider (`unstarted`), what their user messages say of them (`Prompts`) and when that
//! leaves the thread as it is (`left_queued`), and, through `Reconcile`, the events that send
//! unsent prompts back to the held queue, end the work under way with a notice, end the
//! background work left open, idle provider threads, stop sessions and note the cut work. A
//! thread left as it is still drops the background tasks its provider threads list
//! (`Reconcile::ended_tasks`).
//!
//! `tern-server-threads`' `recovery` reads the records in the order upstream does, hands them in
//! here between its reads, ends the native subagents itself (that reads the store) and commits
//! the events in the order these return them.

use std::collections::HashSet;

use serde_json::{Value, json};
use tern_server_projection_model::thread::Thread;

use super::{
    LostWork, Projection, Record, Trigger, app_owned_delegation, cancelled_item,
    is_native_subagent, stale_item_instance,
};
use crate::threads::decide::limit_recovery_with;
use crate::threads::plan::Event;
use crate::threads::stop::SignalId;
use crate::turns::restart_note::never_started;
use crate::turns::schemas::{self, RUN};

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn status(record: &Record) -> &str {
    text(record, "status").unwrap_or_default()
}

fn nonterminal_item(status: &str) -> bool {
    matches!(status, "pending" | "running" | "waiting")
}

fn background_capable(kind: &str) -> bool {
    matches!(kind, "command_execution" | "dynamic_tool" | "subagent")
}

fn with(record: &Record, changes: &[(&str, Value)]) -> Record {
    let mut out = record.clone();
    for (key, value) in changes {
        out.insert((*key).to_owned(), value.clone());
    }
    out
}

/// Whether the provider thread lists background tasks.
fn lists_tasks(provider_thread: &Record) -> bool {
    provider_thread
        .get("pendingBackgroundTasks")
        .and_then(Value::as_array)
        .is_some_and(|tasks| !tasks.is_empty())
}

fn instance(record: &Record) -> Option<String> {
    text(record, "providerInstanceId").map(str::to_owned)
}

/// Whether a run was under way when the server stopped, so recovery ends it, unless it waits
/// on a checkpoint capture the outbox replays.
pub fn under_way(run: &Record) -> bool {
    matches!(
        status(run),
        "preparing" | "starting" | "running" | "waiting"
    )
}

/// How the thread's pending runtime requests end.
#[derive(Debug, Default)]
pub struct Requests<'p> {
    /// Live questions with a question to show, which become answerable by message. A native
    /// subagent's thread has none.
    pub questions: Vec<&'p Record>,
    /// The nodes of the requests answered by message, these questions among them: their nodes
    /// and items stay open for the answer.
    pub message_nodes: Vec<&'p Value>,
    /// The requests no message answers, which expire on a restart and are cancelled on a
    /// shutdown.
    pub ended: Vec<&'p Record>,
}

/// How each of the thread's pending runtime requests ends.
pub fn requests(projection: &Projection) -> Requests<'_> {
    let pending: Vec<&Record> = projection
        .requests
        .iter()
        .filter(|request| status(request) == "pending")
        .collect();
    let questions: Vec<&Record> = pending
        .iter()
        .copied()
        .filter(|request| {
            text(request, "kind") == Some("user_input")
                && request["responseCapability"]["type"] == "live"
                && projection.items.iter().any(|item| {
                    text(item, "type") == Some("user_input_request")
                        && item.get("requestId") == request.get("id")
                        && item.get("nodeId") == request.get("nodeId")
                        && item["questions"].as_array().is_some_and(|questions| {
                            !questions.is_empty()
                                && questions.iter().all(|question| {
                                    !question["question"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .trim()
                                        .is_empty()
                                })
                        })
                })
                && !is_native_subagent(&projection.thread)
        })
        .collect();
    let question_ids: Vec<&Value> = questions.iter().map(|request| &request["id"]).collect();
    let message_nodes: Vec<&Value> = pending
        .iter()
        .filter(|request| {
            request["responseCapability"]["type"] == "message"
                || question_ids.contains(&&request["id"])
        })
        .map(|request| &request["nodeId"])
        .collect();
    let ended: Vec<&Record> = pending
        .iter()
        .copied()
        .filter(|request| {
            request["responseCapability"]["type"] != "message"
                && !question_ids.contains(&&request["id"])
        })
        .collect();
    Requests {
        questions,
        message_nodes,
        ended,
    }
}

/// The runs under way that were still starting and never reached the provider: never started,
/// with no provider turn of their attempt and no pending request on one of their nodes.
pub fn unstarted(runs: &[Record], projection: &Projection) -> Vec<Record> {
    runs.iter()
        .filter(|run| {
            status(run) == "starting"
                && never_started(run)
                && !projection
                    .provider_turns
                    .iter()
                    .any(|turn| turn.get("runAttemptId") == run.get("activeAttemptId"))
                && !projection.requests.iter().any(|request| {
                    status(request) == "pending"
                        && projection.nodes.iter().any(|node| {
                            node.get("id") == request.get("nodeId")
                                && node.get("runId") == run.get("id")
                        })
                })
        })
        .cloned()
        .collect()
}

/// The thread's queued runs, in the order they were read.
pub fn queued(projection: &Projection) -> Vec<Record> {
    projection
        .runs
        .iter()
        .filter(|run| status(run) == "queued")
        .cloned()
        .collect()
}

/// The user messages of the unstarted and queued runs, as read, and what they say of a run.
#[derive(Debug, Clone, Copy)]
pub struct Prompts<'m> {
    messages: &'m [Record],
}

impl<'m> Prompts<'m> {
    pub fn new(messages: &'m [Record]) -> Self {
        Self { messages }
    }

    fn message_of(&self, run: &Record) -> Option<&'m Record> {
        self.messages
            .iter()
            .find(|message| message.get("id") == run.get("userMessageId"))
    }

    /// A provider's notification an agent buffered: its run ends with the work under way.
    pub fn buffered(&self, run: &Record) -> bool {
        self.message_of(run).is_some_and(|message| {
            text(message, "createdBy") == Some("agent")
                && text(message, "creationSource") == Some("provider")
                && message.contains_key("notification")
                && !message.contains_key("delegatedCompletion")
        })
    }

    /// A user's own prompt, which goes back to the held queue to be sent again.
    pub fn retryable(&self, run: &Record) -> bool {
        self.message_of(run).is_some_and(|message| {
            text(message, "createdBy") == Some("user")
                && !message.contains_key("scheduledTaskId")
                && !message.contains_key("notification")
                && !message.contains_key("delegatedCompletion")
        })
    }
}

/// What own mode does not port of the thread's queued and unstarted prompts, so it leaves the
/// thread as it is: a queued delegated completion, or, when a restart continues the project's
/// threads, a scheduled or agent prompt that was never sent.
pub fn left_queued(
    trigger: Trigger,
    continue_after_restart: bool,
    queued: &[Record],
    unstarted: &[Record],
    prompts: Prompts<'_>,
) -> Option<&'static str> {
    if queued.iter().any(|run| {
        prompts
            .message_of(run)
            .is_some_and(|message| message.contains_key("delegatedCompletion"))
    }) {
        return Some("a queued delegated completion");
    }
    let unsent = unstarted.iter().any(|run| {
        !prompts.retryable(run)
            && prompts.message_of(run).is_some_and(|message| {
                !message.contains_key("notification")
                    && !message.contains_key("delegatedCompletion")
                    && (message.contains_key("scheduledTaskId")
                        || text(message, "creationSource") == Some("mcp"))
            })
    });
    (trigger == Trigger::Startup && continue_after_restart && unsent)
        .then_some("an unsent scheduled or agent prompt")
}

/// The unstarted runs whose user's prompt goes back to the held queue.
pub fn retryable_runs(unstarted: &[Record], prompts: Prompts<'_>) -> Vec<Record> {
    unstarted
        .iter()
        .filter(|run| prompts.retryable(run))
        .cloned()
        .collect()
}

/// The ids of the runs that continue past a usage limit and never started: their prompts were
/// never sent.
pub fn unsent_resume_runs(runs: &[Record]) -> Vec<String> {
    runs.iter()
        .filter(|run| {
            run.get("startedAt").is_none_or(Value::is_null)
                && run.contains_key("usageLimitContinuationOfRunId")
        })
        .filter_map(|run| text(run, "id").map(str::to_owned))
        .collect()
}

/// One thread's reconcile: the thread, what ended its work, when, and how a run's signal item
/// is named (`ids::run_signal_item`).
pub struct Reconcile<'a> {
    pub thread_id: &'a str,
    pub trigger: Trigger,
    pub now: String,
    pub signal: SignalId,
}

impl Reconcile<'_> {
    /// The reconcile's command id, which names the trigger, the thread and when it ran.
    pub fn command_id(&self) -> String {
        format!(
            "command:runtime-reconcile:{}:{}:{}",
            self.trigger.name(),
            self.thread_id,
            self.now
        )
    }

    /// Why the work ends: the notice's message and the reason unsettled effects are cancelled.
    pub fn detail(&self) -> String {
        format!(
            "Cancelled because the server {} before the provider work completed.",
            self.trigger.past()
        )
    }

    fn event(
        &self,
        kind: &'static str,
        run: Option<&str>,
        node: Option<&str>,
        provider_instance_id: Option<String>,
        payload: Record,
    ) -> Event {
        Event {
            kind,
            thread_id: self.thread_id.to_owned(),
            run_id: run.map(str::to_owned),
            node_id: node.map(str::to_owned),
            provider_instance_id,
            occurred_at: self.now.clone(),
            payload,
            ..Event::default()
        }
    }

    /// The retried runs' running attempts and root nodes go back to pending, never started.
    pub fn retried(&self, retryable_runs: &[Record], projection: &Projection) -> Vec<Event> {
        let mut events = Vec::new();
        for run in retryable_runs {
            let run_id = text(run, "id");
            for attempt in projection.attempts.iter().filter(|attempt| {
                attempt.get("id") == run.get("activeAttemptId") && status(attempt) == "running"
            }) {
                events.push(self.event(
                    "run-attempt.updated",
                    run_id,
                    text(attempt, "rootNodeId"),
                    instance(run),
                    with(
                        attempt,
                        &[("status", json!("pending")), ("startedAt", Value::Null)],
                    ),
                ));
            }
            for node in projection
                .nodes
                .iter()
                .filter(|node| node.get("id") == run.get("rootNodeId") && status(node) == "running")
            {
                events.push(self.event(
                    "node.updated",
                    run_id,
                    text(node, "id"),
                    instance(run),
                    with(
                        node,
                        &[("status", json!("pending")), ("startedAt", Value::Null)],
                    ),
                ));
            }
        }
        events
    }

    /// The retried runs' user message items (`items`, read in their order) go back to a pending
    /// queued turn.
    pub fn retried_prompts(
        &self,
        items: &[Record],
        retryable_runs: &[Record],
        prompts: Prompts<'_>,
    ) -> Vec<Event> {
        items
            .iter()
            .filter(|item| {
                retryable_runs.iter().any(|run| {
                    run.get("userMessageId") == item.get("messageId") && prompts.retryable(run)
                })
            })
            .map(|item| {
                self.event(
                    "turn-item.updated",
                    text(item, "runId"),
                    None,
                    None,
                    with(
                        item,
                        &[
                            ("inputIntent", json!("queued_turn")),
                            ("status", json!("pending")),
                            ("startedAt", Value::Null),
                            ("completedAt", Value::Null),
                            ("updatedAt", json!(self.now)),
                        ],
                    ),
                )
            })
            .collect()
    }

    /// The held queue: the retried runs leave the runs that end, then they and the queued runs,
    /// in delivery order, are held queued. A buffered notification's run ends with the runs
    /// instead, and a run already held stays as it is unless retried runs renumber the queue.
    pub fn requeue(
        &self,
        runs: &mut Vec<Record>,
        retryable_runs: &[Record],
        queued: &[Record],
        prompts: Prompts<'_>,
    ) -> Vec<Event> {
        runs.retain(|run| {
            !retryable_runs
                .iter()
                .any(|kept| kept.get("id") == run.get("id"))
        });
        let held: Vec<Record> = retryable_runs
            .iter()
            .cloned()
            .chain(super::delivery_order(queued))
            .collect();
        let mut events = Vec::new();
        for (index, run) in held.iter().enumerate() {
            if prompts.buffered(run) {
                runs.push(run.clone());
                continue;
            }
            if run.get("queueHeld") == Some(&json!(true)) && retryable_runs.is_empty() {
                continue;
            }
            let mut changes = vec![("status", json!("queued")), ("queueHeld", json!(true))];
            if !retryable_runs.is_empty() {
                changes.push(("queuePosition", json!(index + 1)));
            }
            events.push(self.event(
                "run.updated",
                text(run, "id"),
                None,
                instance(run),
                schemas::with(run, &changes, RUN),
            ));
        }
        events
    }

    /// An auto-resuming usage limit recovery whose resume never went out takes the reconcile's
    /// command id as its request, so the resume is asked again.
    pub fn limit_recovery(
        &self,
        thread: &Record,
        unsent_resume_runs: &[String],
        command_id: &str,
    ) -> Option<Event> {
        if unsent_resume_runs.is_empty() {
            return None;
        }
        let recovery = thread
            .get("limitRecovery")
            .filter(|recovery| recovery.get("autoResume") == Some(&json!(true)))?;
        let updated_recovery =
            limit_recovery_with(recovery, &[("requestId", json!(command_id))]).ok()?;
        let mut updated_thread = Thread(thread.clone());
        updated_thread.set("limitRecovery", updated_recovery);
        updated_thread.set("updatedAt", json!(self.now));
        let payload = updated_thread.encode().ok()?;
        Some(Event {
            kind: "thread.metadata-updated",
            thread_id: self.thread_id.to_owned(),
            provider_instance_id: None,
            occurred_at: self.now.clone(),
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        })
    }

    /// The unsent resume runs' user message items (`items`, read in their order) become queued
    /// turns, and an open one is cancelled. Returns the events and the items' ids, which the
    /// runs' ends leave alone.
    pub fn resume_prompts(&self, items: &[Record]) -> (Vec<Event>, HashSet<String>) {
        let mut ids = HashSet::new();
        let mut events = Vec::new();
        for item in items {
            if let Some(id) = text(item, "id") {
                ids.insert(id.to_owned());
            }
            let active = nonterminal_item(status(item));
            let mut changes = vec![
                ("inputIntent", json!("queued_turn")),
                ("updatedAt", json!(self.now)),
            ];
            if active {
                changes.push(("status", json!("cancelled")));
                changes.push(("completedAt", json!(self.now)));
            }
            events.push(self.event(
                "turn-item.updated",
                text(item, "runId"),
                None,
                None,
                with(item, &changes),
            ));
        }
        (events, ids)
    }

    /// A question becomes answerable by message; every other request no message answers expires
    /// on a restart, or is cancelled on a shutdown, and cannot be resumed.
    pub fn request_events(&self, requests: &Requests<'_>) -> Vec<Event> {
        let mut events = Vec::new();
        for question in &requests.questions {
            events.push(self.event(
                "runtime-request.updated",
                None,
                text(question, "nodeId"),
                None,
                with(
                    question,
                    &[("responseCapability", json!({ "type": "message" }))],
                ),
            ));
        }
        for request in &requests.ended {
            events.push(self.event(
                "runtime-request.updated",
                None,
                text(request, "nodeId"),
                None,
                with(
                    request,
                    &[
                        (
                            "status",
                            json!(match self.trigger {
                                Trigger::Startup => "expired",
                                Trigger::Shutdown => "cancelled",
                            }),
                        ),
                        (
                            "responseCapability",
                            json!({
                                "type": "not_resumable",
                                "reason": format!(
                                    "The server {} before this runtime request was resolved.",
                                    self.trigger.past()
                                ),
                            }),
                        ),
                        ("resolvedAt", json!(self.now)),
                    ],
                ),
            ));
        }
        events
    }

    /// Each run that ends is cancelled with its open attempts, nodes, provider turns and items,
    /// its streaming messages stop, and, unless it was queued or an unsent resume, it gets a
    /// "Server restarted" or "Server shut down" notice. What a message answers stays open, and a
    /// native subagent cut with its run is recorded in `lost`.
    pub fn ended_runs(
        &self,
        runs: &[Record],
        projection: &Projection,
        message_nodes: &[&Value],
        unsent_resume_runs: &[String],
        unsent_resume_prompts: &HashSet<String>,
        lost: &mut LostWork,
    ) -> Vec<Event> {
        let now = &self.now;
        let detail = self.detail();
        let mut events = Vec::new();
        for run in runs {
            let run_id = text(run, "id");
            events.push(self.event(
                "run.updated",
                run_id,
                None,
                instance(run),
                schemas::with(
                    run,
                    &[
                        ("status", json!("cancelled")),
                        ("queuePosition", Value::Null),
                        ("completedAt", json!(now)),
                    ],
                    RUN,
                ),
            ));
            let attempts: Vec<&Record> = projection
                .attempts
                .iter()
                .filter(|attempt| attempt.get("runId") == run.get("id"))
                .collect();
            for attempt in attempts
                .iter()
                .filter(|attempt| matches!(status(attempt), "pending" | "running"))
            {
                events.push(self.event(
                    "run-attempt.updated",
                    run_id,
                    text(attempt, "rootNodeId"),
                    instance(run),
                    with(
                        attempt,
                        &[("status", json!("cancelled")), ("completedAt", json!(now))],
                    ),
                ));
            }
            for node in projection.nodes.iter().filter(|node| {
                node.get("runId") == run.get("id")
                    && !projection
                        .subagents
                        .iter()
                        .any(|task| app_owned_delegation(task) && task.get("id") == node.get("id"))
                    && !message_nodes.contains(&&node["id"])
                    && nonterminal_item(status(node))
            }) {
                events.push(self.event(
                    "node.updated",
                    run_id,
                    text(node, "id"),
                    instance(run),
                    with(
                        node,
                        &[("status", json!("cancelled")), ("completedAt", json!(now))],
                    ),
                ));
            }
            for turn in projection.provider_turns.iter().filter(|turn| {
                attempts
                    .iter()
                    .any(|attempt| attempt.get("id") == turn.get("runAttemptId"))
                    && matches!(status(turn), "pending" | "running")
            }) {
                events.push(self.event(
                    "provider-turn.updated",
                    run_id,
                    text(turn, "nodeId"),
                    instance(run),
                    with(
                        turn,
                        &[("status", json!("cancelled")), ("completedAt", json!(now))],
                    ),
                ));
            }
            for streaming in projection
                .messages
                .iter()
                .filter(|message| message.get("runId") == run.get("id"))
            {
                events.push(self.event(
                    "message.updated",
                    run_id,
                    text(streaming, "nodeId"),
                    instance(run),
                    with(
                        streaming,
                        &[("streaming", json!(false)), ("updatedAt", json!(now))],
                    ),
                ));
            }
            for item in projection.items.iter().filter(|item| {
                let kind = text(item, "type").unwrap_or_default();
                item.get("runId") == run.get("id")
                    && !text(item, "id").is_some_and(|id| unsent_resume_prompts.contains(id))
                    && text(item, "nodeId").is_none_or(|node| {
                        !message_nodes.iter().any(|id| id.as_str() == Some(node))
                    })
                    && !(kind == "subagent" && app_owned_delegation(item))
                    && kind != "link_request"
                    && kind != "feedback_request"
                    && !(kind == "user_message"
                        && status(item) == "pending"
                        && matches!(
                            text(item, "inputIntent"),
                            Some("steer" | "promoted_queued_to_steer")
                        ))
                    && nonterminal_item(status(item))
            }) {
                // Cut native subagents do not resume; record them for the continuation to restart.
                if text(item, "type") == Some("subagent")
                    && text(item, "origin") == Some("provider_native")
                {
                    lost.record_item(item, projection);
                }
                events.push(self.event(
                    "turn-item.updated",
                    run_id,
                    text(item, "nodeId"),
                    instance(run),
                    cancelled_item(item, now),
                ));
            }
            if status(run) == "queued"
                || run_id.is_some_and(|id| unsent_resume_runs.iter().any(|unsent| unsent == id))
            {
                continue;
            }
            let run_id_text = run_id.unwrap_or_default();
            events.push(self.event(
                "turn-item.updated",
                run_id,
                text(run, "rootNodeId"),
                instance(run),
                schemas::ordered(&[
                    ("id", json!((self.signal)(run_id_text, "server-recovery"))),
                    ("threadId", json!(self.thread_id)),
                    ("runId", json!(run_id_text)),
                    ("nodeId", run["rootNodeId"].clone()),
                    ("providerThreadId", run["providerThreadId"].clone()),
                    ("providerTurnId", Value::Null),
                    ("nativeItemRef", Value::Null),
                    ("parentItemId", Value::Null),
                    ("ordinal", json!(0)),
                    ("status", json!("completed")),
                    (
                        "title",
                        json!(match self.trigger {
                            Trigger::Startup => "Server restarted",
                            Trigger::Shutdown => "Server shut down",
                        }),
                    ),
                    ("startedAt", json!(now)),
                    ("completedAt", json!(now)),
                    ("updatedAt", json!(now)),
                    ("type", json!("system_notice")),
                    ("message", json!(detail)),
                ]),
            ));
        }
        events
    }

    /// Background work no ending run holds (a tool call or subagent another run left open) is
    /// cancelled and recorded in `lost`, with its open node, each node once. An app-owned
    /// delegation continues in its own thread.
    pub fn stale_items(
        &self,
        runs: &[Record],
        projection: &Projection,
        lost: &mut LostWork,
    ) -> Vec<Event> {
        let live_ids: Vec<&Value> = runs.iter().map(|run| &run["id"]).collect();
        let mut stale_nodes: Vec<&str> = Vec::new();
        let mut events = Vec::new();
        for item in &projection.items {
            if item
                .get("runId")
                .is_some_and(|id| !id.is_null() && live_ids.contains(&id))
                || !background_capable(text(item, "type").unwrap_or_default())
                || !nonterminal_item(status(item))
                || app_owned_delegation(item)
            {
                continue;
            }
            let provider_instance_id = stale_item_instance(item, projection);
            lost.record_item(item, projection);
            let run_id = text(item, "runId");
            events.push(self.event(
                "turn-item.updated",
                run_id,
                text(item, "nodeId"),
                provider_instance_id.clone(),
                cancelled_item(item, &self.now),
            ));
            let Some(node) = text(item, "nodeId").and_then(|id| {
                projection
                    .nodes
                    .iter()
                    .find(|node| text(node, "id") == Some(id) && nonterminal_item(status(node)))
            }) else {
                continue;
            };
            let node_id = text(node, "id").unwrap_or_default();
            if stale_nodes.contains(&node_id) {
                continue;
            }
            stale_nodes.push(node_id);
            events.push(self.event(
                "node.updated",
                run_id,
                Some(node_id),
                provider_instance_id,
                with(
                    node,
                    &[
                        ("status", json!("cancelled")),
                        ("completedAt", json!(self.now)),
                    ],
                ),
            ));
        }
        events
    }

    /// An active provider thread goes idle, and one with a background roster drops it, its
    /// tasks recorded in `lost`.
    pub fn provider_threads(&self, projection: &Projection, lost: &mut LostWork) -> Vec<Event> {
        projection
            .provider_threads
            .iter()
            .filter(|thread| status(thread) == "active" || lists_tasks(thread))
            .map(|thread| {
                let idle = status(thread) == "active";
                let status = if idle {
                    json!("idle")
                } else {
                    thread["status"].clone()
                };
                self.released(thread, status, lost)
            })
            .collect()
    }

    /// The background rosters alone, for a thread the reconcile leaves as it is: the processes
    /// that ran the tasks are gone there too, and nothing else would ever clear a list that
    /// keeps the thread waiting. The tasks are recorded in `lost`.
    pub fn ended_tasks(&self, projection: &Projection, lost: &mut LostWork) -> Vec<Event> {
        projection
            .provider_threads
            .iter()
            .filter(|thread| lists_tasks(thread))
            .map(|thread| self.released(thread, thread["status"].clone(), lost))
            .collect()
    }

    /// `provider_thread` as `status` with no background task, its tasks recorded in `lost`.
    fn released(&self, provider_thread: &Record, status: Value, lost: &mut LostWork) -> Event {
        lost.record_roster(provider_thread);
        let mut payload = with(
            provider_thread,
            &[
                ("status", status),
                ("pendingBackgroundTasks", json!([])),
                ("updatedAt", json!(self.now)),
            ],
        );
        payload = schemas::provider_thread(&payload).unwrap_or(payload);
        Event {
            driver: text(provider_thread, "driver").map(str::to_owned),
            ..self.event(
                "provider-thread.updated",
                None,
                None,
                instance(provider_thread),
                payload,
            )
        }
    }

    /// A live session stops; an errored one with extension statuses keeps its error and drops
    /// them.
    pub fn sessions(&self, projection: &Projection) -> Vec<Event> {
        let mut events = Vec::new();
        for session in &projection.sessions {
            let errored = status(session) == "error";
            let extensions = session["extensionStatuses"]
                .as_array()
                .is_some_and(|list| !list.is_empty());
            if matches!(status(session), "stopped" | "error") && !(errored && extensions) {
                continue;
            }
            let mut changes = vec![("status", json!(if errored { "error" } else { "stopped" }))];
            if session.contains_key("extensionStatuses") {
                changes.push(("extensionStatuses", json!([])));
            }
            changes.push(("updatedAt", json!(self.now)));
            changes.push((
                "lastError",
                if errored {
                    session["lastError"].clone()
                } else {
                    Value::Null
                },
            ));
            let mut payload = with(session, &changes);
            // Its turn ended with the server, before the agent could answer it.
            payload.shift_remove("silentSince");
            events.push(Event {
                driver: text(session, "driver").map(str::to_owned),
                ..self.event(
                    "provider-session.updated",
                    None,
                    None,
                    instance(session),
                    payload,
                )
            });
        }
        events
    }

    /// The cut work, noted on the run that records it. A separate event, so a stale run snapshot
    /// never overwrites a later lifecycle change.
    pub fn notes(&self, lost: &LostWork, runs: &[Record]) -> Vec<Event> {
        lost.notes(runs)
            .into_iter()
            .map(|(note_run, payload)| {
                self.event(
                    "run.background-work-cancelled",
                    text(note_run, "id"),
                    None,
                    instance(note_run),
                    payload,
                )
            })
            .collect()
    }
}
