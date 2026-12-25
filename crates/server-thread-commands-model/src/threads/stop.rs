//! What stopping a thread's work decides, ported from `Orchestrator.ts`: `thread.stop`
//! (`dispatchThreadStop`, `dispatchRunInterrupt`, `markStoppedRun`, `holdStoppedThread`), the
//! settle of a run whose terminal never comes (`settleInterruptedRun`), the background work a
//! Stop ends (`settleBackgroundWork`) and `thread.background-work.settle`
//! (`dispatchBackgroundWorkSettle`), from the runs, nodes, turns and items that
//! `tern-server-threads`' `control` reads in the command's transaction and hands in.
//!
//! What reads the store between these steps stays there: whether Stop already reached a run,
//! whether a restart continuation waits, the delegated results a Stop disposes of and the
//! native subagent trees that end with the work.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::parse_millis;

use super::control::{is_active, scoped, settled};
use super::decide::{end_watches, limit_recovery_with, thread_event};
use super::plan::{Effect, Event, Plan, Refusal, not_applied, not_applied_yet};
use crate::turns::schemas::ordered;

/// `RUN_STOPPED_BY_USER_REASON`.
pub const STOPPED_BY_USER: &str = "Stopped by user";

/// How a run's signal item is named (`ids::run_signal_item`): the run, then the signal.
pub type SignalId = fn(&str, &str) -> String;

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn ordinal(run: &Map<String, Value>) -> i64 {
    run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)
}

/// The interrupt request item Stop leaves on a run (`run_interrupt_request`).
pub fn interrupt_request(
    signal: SignalId,
    thread_id: &str,
    run: &Map<String, Value>,
    provider_thread_id: &Value,
    provider_turn_id: &Value,
    reason: &str,
    now: &str,
) -> Map<String, Value> {
    let run_id = text(run, "id").unwrap_or_default();
    ordered(&[
        ("id", json!(signal(run_id, "interrupt-request"))),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", run["rootNodeId"].clone()),
        ("providerThreadId", provider_thread_id.clone()),
        ("providerTurnId", provider_turn_id.clone()),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        // `normalizeEvents` gives it its place in the run's range.
        ("ordinal", json!(0)),
        ("status", json!("completed")),
        ("title", json!("Interrupt requested")),
        ("startedAt", json!(now)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("type", json!("run_interrupt_request")),
        ("message", json!(reason)),
    ])
}

/// Whether Stop can leave its mark on a run: it has a root node and a provider thread.
pub fn markable(run: &Map<String, Value>) -> bool {
    run.get("rootNodeId").is_some_and(|id| !id.is_null())
        && run.get("providerThreadId").is_some_and(|id| !id.is_null())
}

/// Whether `events` already mark Stop on the run `run_id`.
pub fn marked_in(events: &[Event], run_id: &str) -> bool {
    events.iter().any(|event| {
        event.kind == "turn-item.updated"
            && text(&event.payload, "runId") == Some(run_id)
            && text(&event.payload, "type") == Some("run_interrupt_request")
    })
}

/// `markStoppedRun`'s item: Stop recorded on a run with no provider turn to interrupt, scoped to
/// `run_id`.
pub fn stop_mark(
    signal: SignalId,
    thread_id: &str,
    run_id: Option<&str>,
    run: &Map<String, Value>,
    reason: &str,
    now: &str,
) -> Event {
    scoped(
        "turn-item.updated",
        thread_id,
        run_id,
        text(run, "rootNodeId"),
        text(run, "providerInstanceId"),
        now,
        interrupt_request(
            signal,
            thread_id,
            run,
            &run["providerThreadId"],
            &Value::Null,
            reason,
            now,
        ),
    )
}

/// The run a Stop with nothing running marks: the thread's last run that ran, when it has ended
/// and can carry the mark.
pub fn last_to_mark(runs: &[Map<String, Value>]) -> Option<&Map<String, Value>> {
    super::control::latest_executed(runs).filter(|run| !is_active(run) && markable(run))
}

/// Whether a run's restart continuation may still start: the run was cancelled, or failed as a
/// restart's continuation.
pub fn continued(run: &Map<String, Value>) -> bool {
    match text(run, "status") {
        Some("cancelled") => true,
        Some("failed") => run.contains_key("restartContinuationOfRunId"),
        _ => false,
    }
}

/// Whether Stop holds a run: it is queued and not held yet.
pub fn unheld(run: &Map<String, Value>) -> bool {
    text(run, "status") == Some("queued") && run.get("queueHeld") != Some(&json!(true))
}

/// `holdStoppedThread`'s limit recovery: the usage limit the `latest` run stopped on (its root
/// failure, `failure`), or the thread's armed recovery, kept with its automatic resume off under
/// the Stop's request. Nothing changes when the recovery is already the one kept and disarmed.
pub fn disarmed_recovery(
    thread: &mut Thread,
    latest: Option<&Map<String, Value>>,
    failure: Option<&Map<String, Value>>,
    command_id: &str,
    now: &str,
) -> Result<Option<Event>, Refusal> {
    let stored = thread.get("limitRecovery").filter(|value| !value.is_null());
    let mut recovery = stored.cloned();
    if let (Some(latest), Some(failure)) = (latest, failure)
        && text(failure, "class") == Some("usage_limit")
        && text(failure, "resetAt").is_some_and(|at| parse_millis(at).is_some())
        && recovery.as_ref().is_none_or(|recovery| {
            recovery.get("runId") != latest.get("id")
                || recovery.get("resetAt") != failure.get("resetAt")
        })
    {
        recovery = Some(json!({
            "runId": latest.get("id"),
            "resetAt": failure.get("resetAt"),
            "autoResume": false,
            "snooze": false,
        }));
    }
    let Some(recovery) = recovery else {
        return Ok(None);
    };
    if stored == Some(&recovery) && recovery.get("autoResume") != Some(&json!(true)) {
        return Ok(None);
    }
    let recovery = limit_recovery_with(
        &recovery,
        &[
            ("autoResume", json!(false)),
            ("requestId", json!(command_id)),
        ],
    )?;
    thread.set("limitRecovery", recovery);
    thread.set("updatedAt", json!(now));
    let mut event = thread_event("thread.metadata-updated", thread, now)?;
    event.provider_instance_id = None;
    Ok(Some(event))
}

/// The thread's pull request watches ended, when it watches any, as Stop ends them.
pub fn watches_ended(thread: &mut Thread, now: &str) -> Result<Option<Event>, Refusal> {
    let watched = thread
        .get("pullRequests")
        .and_then(Value::as_array)
        .is_some_and(|links| links.iter().any(|link| link.get("watch").is_some()));
    if !watched {
        return Ok(None);
    }
    end_watches(thread)?;
    thread_event("thread.pull-request-synced", thread, now).map(Some)
}

/// The run Stop interrupts: the latest preparing, starting or running one.
pub fn running(runs: &[Map<String, Value>]) -> Option<&Map<String, Value>> {
    runs.iter().rev().find(|run| {
        matches!(
            text(run, "status"),
            Some("preparing" | "starting" | "running")
        )
    })
}

/// The run Stop reaches: the `running` one, or, with nothing running and `background` work
/// left, the latest run that is not queued, through which a background subagent that outlived
/// its turn is reached.
pub fn stop_target<'a>(
    runs: &'a [Map<String, Value>],
    running: Option<&'a Map<String, Value>>,
    background: bool,
) -> Option<&'a Map<String, Value>> {
    running.or_else(|| {
        background
            .then(|| {
                runs.iter()
                    .rev()
                    .find(|run| text(run, "status") != Some("queued"))
            })
            .flatten()
    })
}

/// Why Stop does not reach a run yet: one whose workspace is still prepared.
pub fn stoppable(run: &Map<String, Value>) -> Result<(), Refusal> {
    if text(run, "status") == Some("preparing") {
        return Err(not_applied_yet(
            "stopping a run while its workspace is prepared",
        ));
    }
    Ok(())
}

/// `delegated-tasks.stop`, queued after the interrupt for a thread that delegated tasks.
pub fn delegated_stop(command_id: &str, reason: Option<&str>) -> Effect {
    let mut request = json!({ "type": "delegated-tasks.stop" });
    if let Some(reason) = reason {
        request["reason"] = json!(reason);
    }
    Effect {
        id: format!("effect:{command_id}:delegated-tasks.stop"),
        request,
    }
}

/// What an explicit interrupt selects.
#[derive(Debug, PartialEq)]
pub enum Selected<'a> {
    /// The run is queued, so the interrupt cancels it (`queued-run.cancel`).
    Queued,
    /// Nothing to interrupt: the run's status, or `no_active_run`.
    Unchanged {
        run_id: Option<String>,
        status: String,
    },
    Refused(Refusal),
    /// The run under way to interrupt.
    Run(&'a Map<String, Value>),
}

/// The run an interrupt of the thread's `runs` selects, the `requested` one or the latest under
/// way.
pub fn select_interrupt<'a>(
    thread_id: &str,
    runs: &'a [Map<String, Value>],
    requested: Option<&str>,
) -> Selected<'a> {
    if let Some(id) = requested {
        let Some(run) = runs.iter().find(|run| text(run, "id") == Some(id)) else {
            return Selected::Refused(Refusal::Failed {
                name: "ThreadManagementRunNotFoundError",
                message: format!("Run {id} was not found in thread {thread_id}."),
            });
        };
        match text(run, "status").unwrap_or_default() {
            "queued" => return Selected::Queued,
            status @ ("completed" | "failed" | "cancelled" | "interrupted" | "rolled_back") => {
                return Selected::Unchanged {
                    run_id: Some(id.into()),
                    status: status.into(),
                };
            }
            _ => {}
        }
    }
    let active = runs.iter().rfind(|run| is_active(run));
    match active.filter(|run| requested.is_none() || text(run, "id") == requested) {
        Some(run) => Selected::Run(run),
        None => match requested {
            None => Selected::Unchanged {
                run_id: None,
                status: "no_active_run".into(),
            },
            Some(id) => Selected::Refused(Refusal::Failed {
                name: "ThreadManagementThreadNotInterruptibleError",
                message: format!("Run {id} is not interruptible."),
            }),
        },
    }
}

/// Why a run whose root node or provider thread is missing is not interrupted.
pub fn unreachable(run_id: &str, stop: bool) -> Refusal {
    if !stop {
        return Refusal::Dispatch(format!("Run {run_id} is not interruptible."));
    }
    not_applied(
        "stopping a run whose root node or provider thread is missing",
        "not ported",
    )
}

/// `hasBackgroundWork`: `background` work is left and `run` is the latest run that is not
/// queued.
pub fn has_background(
    runs: &[Map<String, Value>],
    run: &Map<String, Value>,
    background: bool,
) -> bool {
    background
        && runs
            .iter()
            .rev()
            .find(|candidate| text(candidate, "status") != Some("queued"))
            .is_some_and(|latest| text(latest, "id") == text(run, "id"))
}

/// The provider turn of the run's active attempt an interrupt reaches, of its `turns` by
/// ordinal: the latest one while the run runs or leaves background work, else the latest still
/// running.
pub fn current_turn(
    turns: Vec<Map<String, Value>>,
    run: &Map<String, Value>,
    has_background: bool,
) -> Option<Map<String, Value>> {
    let run_running = text(run, "status") == Some("running");
    turns
        .into_iter()
        .rev()
        .find(|turn| run_running || text(turn, "status") == Some("running") || has_background)
}

/// The run an interrupt reaches, with the records it reads of it.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub signal: SignalId,
    pub thread_id: &'a str,
    pub run: &'a Map<String, Value>,
    pub root: &'a Map<String, Value>,
    pub provider_thread: &'a Map<String, Value>,
    pub now: &'a str,
}

impl Target<'_> {
    fn run_id(&self) -> &str {
        text(self.run, "id").unwrap_or_default()
    }

    /// An event of the run on its root node.
    pub fn event(&self, kind: &'static str, payload: Map<String, Value>) -> Event {
        scoped(
            kind,
            self.thread_id,
            Some(self.run_id()),
            text(self.root, "id"),
            text(self.run, "providerInstanceId"),
            self.now,
            payload,
        )
    }

    /// The interrupt request item, on the provider turn the interrupt reaches.
    pub fn request(
        &self,
        provider_turn: Option<&Map<String, Value>>,
        reason: &str,
    ) -> Map<String, Value> {
        interrupt_request(
            self.signal,
            self.thread_id,
            self.run,
            &self.provider_thread["id"],
            &provider_turn.map_or(Value::Null, |turn| turn["id"].clone()),
            reason,
            self.now,
        )
    }

    /// Why a run with no provider turn is not interrupted before its start: it is not under way.
    pub fn interruptible(&self) -> Result<(), Refusal> {
        if !is_active(self.run) {
            return Err(Refusal::Dispatch(format!(
                "Run {} is not interruptible.",
                self.run_id()
            )));
        }
        Ok(())
    }

    /// A run interrupted before its provider turn started, with its active `attempt`: the
    /// request, its result, and the attempt, root node and run interrupted.
    pub fn before_start(
        &self,
        attempt: Option<&Map<String, Value>>,
        request: Map<String, Value>,
    ) -> Result<Vec<Event>, Refusal> {
        let run_id = self.run_id();
        let Some(attempt) = attempt else {
            return Err(Refusal::Dispatch(format!(
                "Run {run_id} has no active attempt to interrupt."
            )));
        };
        let now = self.now;
        let request_id = text(&request, "id").unwrap_or_default().to_owned();
        let result = ordered(&[
            ("id", json!((self.signal)(run_id, "interrupt-result"))),
            ("threadId", json!(self.thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", self.root["id"].clone()),
            ("providerThreadId", self.provider_thread["id"].clone()),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("parentItemId", json!(request_id)),
            ("ordinal", json!(0)),
            ("status", json!("interrupted")),
            ("title", json!("Interrupted")),
            ("startedAt", json!(now)),
            ("completedAt", json!(now)),
            ("updatedAt", json!(now)),
            ("type", json!("run_interrupt_result")),
            ("message", json!("Run interrupted before provider start")),
        ]);
        Ok(vec![
            self.event("turn-item.updated", request),
            self.event("turn-item.updated", result),
            self.event("run-attempt.updated", settled(attempt, "interrupted", now)),
            self.event("node.updated", settled(self.root, "interrupted", now)),
            self.event("run.updated", settled(self.run, "interrupted", now)),
        ])
    }

    /// The plan of an interrupt before start: its `events`, and the run's start and restart
    /// effects cancelled.
    pub fn before_start_plan(&self, events: Vec<Event>) -> Plan {
        Plan {
            events,
            effects: Vec::new(),
            cancel_unsettled: Some((
                &["provider-turn.start", "provider-turn.restart"],
                format!(
                    "Run {} was interrupted before its provider turn started.",
                    self.run_id()
                ),
            )),
            ..Plan::default()
        }
    }

    /// The session to ask for the interrupt, when it is live. A Stop of a provider thread with
    /// no session is refused.
    pub fn session<'s>(
        &'s self,
        stop: bool,
        live_sessions: &HashSet<String>,
    ) -> Result<Option<&'s str>, Refusal> {
        let session_id = text(self.provider_thread, "providerSessionId");
        if stop && session_id.is_none() {
            return Err(Refusal::Dispatch(format!(
                "Provider thread {} has no active provider session.",
                text(self.provider_thread, "id").unwrap_or_default()
            )));
        }
        Ok(session_id.filter(|id| live_sessions.contains(*id)))
    }

    /// `provider-turn.interrupt` of the live session's turn. An explicit interrupt names the run
    /// it expects, so a run that ended meanwhile is not the one interrupted. A Stop names the run
    /// it reached (`stoppedRunId`), which can be a later one than the turn's: a run that ended
    /// before its turn started leaves the background work of an earlier turn to Stop.
    pub fn interrupt_effect(
        &self,
        command_id: &str,
        session_id: &str,
        provider_turn: &Map<String, Value>,
        stop: bool,
    ) -> Effect {
        let provider_turn_id = text(provider_turn, "id").unwrap_or_default();
        let mut request = json!({
            "type": "provider-turn.interrupt",
            "providerSessionId": session_id,
            "providerThreadId": self.provider_thread["id"],
            "providerTurnId": provider_turn_id,
        });
        let names = if stop {
            "stoppedRunId"
        } else {
            "expectedRunId"
        };
        request[names] = json!(self.run_id());
        Effect {
            id: format!("effect:{command_id}:provider-turn.interrupt:{provider_turn_id}"),
            request,
        }
    }
}

/// What `settle_interrupted` settles.
#[derive(Debug, Clone, Copy)]
pub struct Settling<'a> {
    pub signal: SignalId,
    pub thread_id: &'a str,
    pub run: &'a Map<String, Value>,
    pub root: &'a Map<String, Value>,
    pub provider_turn: &'a Map<String, Value>,
    pub provider_thread: &'a Map<String, Value>,
    pub reason: &'a str,
    pub now: &'a str,
}

/// Whether a Stop settles the run itself: its provider turn's `attempt` is the run's active one,
/// the run runs, and the attempt started.
pub fn settles(run: &Map<String, Value>, attempt: &Map<String, Value>) -> bool {
    text(run, "activeAttemptId") == text(attempt, "id")
        && text(run, "status") == Some("running")
        && text(attempt, "status") != Some("pending")
}

/// What a settled run leaves open, each in the order the store lists it.
#[derive(Debug, Default)]
pub struct Open {
    /// Its messages still streaming.
    pub messages: Vec<Map<String, Value>>,
    /// Its subagents that are not delegated tasks.
    pub subagents: Vec<Map<String, Value>>,
    /// The ids of its delegated tasks, whose nodes their child threads settle.
    pub delegated: HashSet<String>,
    /// Its nodes under way.
    pub nodes: Vec<Map<String, Value>>,
    /// Its answers and reasoning under way, and the approvals and questions it waits on.
    pub items: Vec<Map<String, Value>>,
    /// The runtime requests pending on its nodes.
    pub requests: Vec<Map<String, Value>>,
}

/// `settleInterruptedRun`: a Stop with no terminal to ingest, as when the provider session is
/// gone, settles the run itself. Its turn, attempt and open nodes are interrupted, its
/// streaming messages stop, its open answers and runtime requests are closed, its checkpoint is
/// captured, and its provider-native subagents end with it.
pub fn settle_interrupted(
    settling: &Settling<'_>,
    attempt: &Map<String, Value>,
    open: Open,
    events: &mut Vec<Event>,
    effects: &mut Vec<Effect>,
) {
    let Settling {
        signal,
        thread_id,
        run,
        root,
        provider_turn,
        provider_thread,
        reason,
        now,
    } = *settling;
    let run_id = text(run, "id").unwrap_or_default();
    let instance = text(run, "providerInstanceId");
    let root_id = text(root, "id");
    let event = |kind: &'static str, node: Option<&str>, payload: Map<String, Value>| {
        scoped(kind, thread_id, Some(run_id), node, instance, now, payload)
    };
    if text(provider_turn, "status") == Some("running") {
        events.push(event(
            "provider-turn.updated",
            root_id,
            settled(provider_turn, "interrupted", now),
        ));
    }
    if text(attempt, "status") == Some("running") {
        events.push(event(
            "run-attempt.updated",
            root_id,
            settled(attempt, "interrupted", now),
        ));
    }
    if text(provider_thread, "status") == Some("active")
        && provider_thread.get("lastRunOrdinal") == run.get("ordinal")
    {
        let mut idle = provider_thread.clone();
        idle.insert("status".into(), json!("idle"));
        idle.insert("updatedAt".into(), json!(now));
        let mut updated = event("provider-thread.updated", root_id, idle);
        updated.driver = text(provider_thread, "driver").map(str::to_owned);
        events.push(updated);
    }
    let Open {
        messages,
        subagents,
        delegated,
        nodes,
        items,
        requests,
    } = open;
    for mut message in messages {
        message.insert("streaming".into(), json!(false));
        message.insert("updatedAt".into(), json!(now));
        let node = text(&message, "nodeId")
            .map(str::to_owned)
            .or(root_id.map(str::to_owned));
        events.push(event("message.updated", node.as_deref(), message));
    }
    // `cascadeTerminalizeRunOwnedSubagents`: the run's provider-native subagents with their
    // nodes, its other open nodes, its streaming answers and the requests it waits on. A
    // delegated task's node stays: its child thread settles it.
    let nodes: Vec<Map<String, Value>> = nodes
        .into_iter()
        .filter(|node| text(node, "id").is_none_or(|id| !delegated.contains(id)))
        .collect();
    let node_of = |id: &str| nodes.iter().find(|node| text(node, "id") == Some(id));
    let mut ended_nodes = HashSet::new();
    for subagent in &subagents {
        let id = text(subagent, "id").unwrap_or_default();
        if matches!(
            text(subagent, "status"),
            Some("pending" | "running" | "waiting")
        ) {
            let mut payload = settled(subagent, "interrupted", now);
            payload.insert("updatedAt".into(), json!(now));
            let mut ended = scoped(
                "subagent.updated",
                text(subagent, "threadId").unwrap_or(thread_id),
                Some(run_id),
                Some(id),
                text(subagent, "providerInstanceId"),
                now,
                payload,
            );
            ended.driver = text(subagent, "driver").map(str::to_owned);
            events.push(ended);
        }
        if let Some(node) = node_of(id) {
            ended_nodes.insert(id.to_owned());
            events.push(event(
                "node.updated",
                Some(id),
                settled(node, "interrupted", now),
            ));
        }
    }
    for node in &nodes {
        let id = text(node, "id").map(str::to_owned);
        if id.as_ref().is_some_and(|id| ended_nodes.contains(id)) {
            continue;
        }
        events.push(event(
            "node.updated",
            id.as_deref(),
            settled(node, "interrupted", now),
        ));
    }
    for mut item in items {
        if item.contains_key("streaming") {
            item.insert("streaming".into(), json!(false));
        }
        item.insert("status".into(), json!("interrupted"));
        item.insert("completedAt".into(), json!(now));
        item.insert("updatedAt".into(), json!(now));
        let node = text(&item, "nodeId").map(str::to_owned);
        events.push(event("turn-item.updated", node.as_deref(), item));
    }
    for mut request in requests {
        request.insert("status".into(), json!("cancelled"));
        request.insert("resolvedAt".into(), json!(now));
        request.insert(
            "responseCapability".into(),
            json!({ "type": "not_resumable", "reason": "The run was interrupted." }),
        );
        let node = text(&request, "nodeId").map(str::to_owned);
        events.push(event("runtime-request.updated", node.as_deref(), request));
    }
    events.push(event(
        "turn-item.updated",
        root_id,
        ordered(&[
            ("id", json!(signal(run_id, "interrupt-result"))),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", root["id"].clone()),
            ("providerThreadId", provider_thread["id"].clone()),
            (
                "providerTurnId",
                root.get("providerTurnId").cloned().unwrap_or(Value::Null),
            ),
            ("nativeItemRef", Value::Null),
            ("parentItemId", json!(signal(run_id, "interrupt-request"))),
            ("ordinal", json!(ordinal(run) * 100 + 98)),
            ("status", json!("interrupted")),
            ("title", json!("Interrupted")),
            ("startedAt", json!(now)),
            ("completedAt", json!(now)),
            ("updatedAt", json!(now)),
            ("type", json!("run_interrupt_result")),
            ("message", json!(reason)),
        ]),
    ));
    let mut finished = settled(run, "interrupted", now);
    finished.shift_remove("delegatedCompletion");
    events.push(event("run.updated", root_id, finished));
    if let Some(scope_id) = text(root, "checkpointScopeId") {
        effects.push(Effect {
            id: format!("effect:checkpoint.capture:{run_id}"),
            request: json!({
                "type": "checkpoint.capture",
                "runId": run_id,
                "scopeId": scope_id,
            }),
        });
    }
}

/// What `settleBackgroundWork` reads: the thread's runs and provider threads, and the sessions
/// still live.
#[derive(Debug, Clone, Copy)]
pub struct Background<'a> {
    pub thread_id: &'a str,
    pub runs: &'a [Map<String, Value>],
    pub provider_threads: &'a [Map<String, Value>],
    /// The provider thread Stop reached, whose session is gone whatever it reports.
    pub stopped_provider_thread: Option<&'a str>,
    /// The stopped run's ordinal: the work of the runs up to it ends.
    pub through_ordinal: i64,
    pub live_sessions: &'a HashSet<String>,
    pub now: &'a str,
}

impl Background<'_> {
    /// Whether a live session still runs the provider thread `id`.
    fn live(&self, id: Option<&str>) -> bool {
        self.provider_threads
            .iter()
            .find(|thread| text(thread, "id") == id)
            .and_then(|thread| text(thread, "providerSessionId"))
            .is_some_and(|session| self.live_sessions.contains(session))
    }
}

/// `settleBackgroundWork`'s tool calls: of the thread's open command, tool and subagent `items`,
/// those of the runs up to the stopped one, interrupted unless a live session still runs them.
/// A subagent's item ends its native tree too, which the caller reads.
pub fn interrupted_work(background: &Background<'_>, items: Vec<Map<String, Value>>) -> Vec<Event> {
    let Background {
        thread_id,
        runs,
        stopped_provider_thread,
        through_ordinal,
        now,
        ..
    } = *background;
    let run_of = |id: Option<&str>| runs.iter().find(|run| text(run, "id") == id);
    let mut events = Vec::new();
    for mut item in items {
        let run = run_of(text(&item, "runId"));
        if run.is_some_and(|run| {
            text(run, "status") == Some("rolled_back") || ordinal(run) > through_ordinal
        }) {
            continue;
        }
        let provider_thread = text(&item, "providerThreadId");
        if provider_thread.is_some()
            && provider_thread != stopped_provider_thread
            && background.live(provider_thread)
        {
            continue;
        }
        item.insert("status".into(), json!("interrupted"));
        item.insert("completedAt".into(), json!(now));
        item.insert("updatedAt".into(), json!(now));
        let (run_id, node_id) = (
            text(&item, "runId").map(str::to_owned),
            text(&item, "nodeId").map(str::to_owned),
        );
        events.push(scoped(
            "turn-item.updated",
            thread_id,
            run_id.as_deref(),
            node_id.as_deref(),
            run.and_then(|run| text(run, "providerInstanceId")),
            now,
            item,
        ));
    }
    events
}

/// `settleBackgroundWork`'s task lists: each provider thread that reports background tasks
/// cleared, and set idle when its last run is up to the stopped one, unless a live session other
/// than the stopped thread's still reports them.
pub fn cleared_tasks(background: &Background<'_>) -> Vec<Event> {
    let Background {
        thread_id,
        provider_threads,
        stopped_provider_thread,
        through_ordinal,
        now,
        ..
    } = *background;
    let mut events = Vec::new();
    for provider_thread in provider_threads {
        let tasks = provider_thread
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let id = text(provider_thread, "id");
        // The stopped thread's session is gone, so nothing still reports its work.
        if tasks == 0 || (id != stopped_provider_thread && background.live(id)) {
            continue;
        }
        let mut cleared = provider_thread.clone();
        let ended = text(provider_thread, "status") == Some("active")
            && provider_thread
                .get("lastRunOrdinal")
                .and_then(Value::as_i64)
                .is_some_and(|last| last <= through_ordinal);
        if ended {
            cleared.insert("status".into(), json!("idle"));
        }
        cleared.insert("pendingBackgroundTasks".into(), json!([]));
        cleared.insert("updatedAt".into(), json!(now));
        let mut updated = scoped(
            "provider-thread.updated",
            thread_id,
            None,
            None,
            text(provider_thread, "providerInstanceId"),
            now,
            cleared,
        );
        updated.driver = text(provider_thread, "driver").map(str::to_owned);
        events.push(updated);
    }
    events
}

/// The run a `thread.background-work.settle` settles: the one whose attempt `attempt_id` the
/// stopped turn ran, unless it is under way on another attempt since.
pub fn stopped_run<'a>(
    runs: &'a [Map<String, Value>],
    run_id: Option<&str>,
    attempt_id: &str,
) -> Option<&'a Map<String, Value>> {
    let stopped = runs
        .iter()
        .find(|run| run_id.is_some() && text(run, "id") == run_id)?;
    if is_active(stopped) && text(stopped, "activeAttemptId") != Some(attempt_id) {
        return None;
    }
    Some(stopped)
}

/// The run whose work a `thread.background-work.settle` ends, with that of the runs before it:
/// the later one Stop reached (`reached_run_id`) unless it is under way, else the `stopped` one.
pub fn reached_run<'a>(
    runs: &'a [Map<String, Value>],
    reached_run_id: Option<&str>,
    stopped: &'a Map<String, Value>,
) -> &'a Map<String, Value> {
    reached_run_id
        .and_then(|id| runs.iter().find(|run| text(run, "id") == Some(id)))
        .filter(|run| ordinal(run) > ordinal(stopped) && !is_active(run))
        .unwrap_or(stopped)
}

/// Whether a run after the `stopped` one started since, whose work is not the Stop's.
pub fn newer_started(runs: &[Map<String, Value>], stopped: &Map<String, Value>) -> bool {
    runs.iter().any(|run| {
        run["ordinal"].as_i64() > stopped["ordinal"].as_i64()
            && text(run, "status") != Some("queued")
            && (is_active(run) || text(run, "startedAt").is_some())
    })
}
