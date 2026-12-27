//! What a run decides while its session's events are ingested and when it settles, ported from
//! `RunExecutionService.ts`.
//!
//! - **The stream.** A snapshot goes to the commit batcher by its entity (`snapshot_key`); every
//!   other event is a control. A terminal without a status fails (`with_status`), a held
//!   streaming item takes its position at once (`held_streaming_item`), and a turn that starts
//!   running takes the steers parked for it (`started_attempt`).
//! - **Routing.** A run takes its own turn's events and its children's, and a turn that failed to
//!   start ends with the terminal its start published (`route`). The root provider thread's
//!   updates (`root_thread_update`) are written while the run is current, and after the
//!   terminal while it still owns the thread (`owns_provider_thread`). They report the thread
//!   as the adapter holds it (`adapter_thread`) and whether background work is left
//!   (`reports_pending_work`). Until the run's turn ends, an earlier turn that ends late does
//!   not take the thread back (`as_run_holds`).
//! - **Stopping.** The run reads until its turn ended, the turns it drives settled and no
//!   background work is left (`should_stop`). A stream that ends without a terminal settles the
//!   run as failed (`ended_early`).
//! - **Settling.** `writeFinalRunEvents` settles the attempt, the run, its root node and its
//!   provider thread with the turn's status, ends the child work an interrupted, failed or
//!   cancelled turn holds open (`ends_open_children`), notes why it stopped and leaves a failed
//!   turn's error item (`final_events`). It queues the checkpoint (`checkpoint`) and lets the
//!   queue behind it start (`queue_now`). Work that outlives a lost process ends with it
//!   (`lost_tool_call`, `end_outlived`).
//!
//! `tern-server-threads`' `turns::run` reads what each decision asks for and writes what comes
//! back.

use std::borrow::Cow;

use serde_json::{Map, Value, json};

use super::children::{self, Children, Identity, Open, Owner, Routing};
use super::domain::Domain;
use super::ingest::{self, Input};
use super::schemas::ordered;
use crate::threads::plan::Effect;

type Record = Map<String, Value>;

/// `RUN_STOPPED_BY_PROVIDER_REASON`.
pub const STOPPED_BY_PROVIDER: &str = "Stopped by the provider";

/// The run under way, as the running transition wrote it.
#[derive(Debug, Clone)]
pub struct Run {
    pub thread_id: String,
    pub run: Record,
    pub attempt: Record,
    pub root_node: Record,
    pub scope_id: String,
    pub provider_thread_id: String,
    pub provider_thread: Record,
    pub instance_id: String,
    pub session_id: String,
    pub delegated: bool,
    /// The child threads and provider threads of the thread's completed native subagents,
    /// which this run takes if the provider resumes them.
    pub related_threads: Vec<String>,
    pub related_provider_threads: Vec<String>,
}

impl Run {
    pub fn id(&self) -> &str {
        self.run["id"].as_str().unwrap_or_default()
    }

    pub fn root_id(&self) -> &str {
        self.root_node["id"].as_str().unwrap_or_default()
    }

    pub fn attempt_id(&self) -> &str {
        self.attempt["id"].as_str().unwrap_or_default()
    }

    pub fn identity(&self) -> Identity<'_> {
        Identity {
            thread_id: &self.thread_id,
            run_id: self.id(),
            attempt_id: self.attempt_id(),
            provider_thread_id: &self.provider_thread_id,
        }
    }

    pub fn owner(&self) -> Owner<'_> {
        Owner {
            thread_id: &self.thread_id,
            run_id: self.id(),
            provider_instance_id: &self.instance_id,
        }
    }

    pub fn input(&self) -> Input<'_> {
        Input {
            thread_id: &self.thread_id,
            run_id: Some(self.id()),
            node_id: Some(self.root_id()),
            provider_instance_id: &self.instance_id,
        }
    }
}

/// The entity key of a snapshot the batcher takes, or `None` for a control.
pub fn snapshot_key(event: &Value) -> Option<String> {
    let entity = match event["type"].as_str()? {
        "node.updated" => &event["node"],
        "message.updated" => &event["message"],
        "turn_item.updated" => &event["turnItem"],
        "plan.updated" => &event["plan"],
        _ => return None,
    };
    Some(format!(
        "{}:{}",
        event["type"].as_str().unwrap_or_default(),
        entity["id"].as_str().unwrap_or_default()
    ))
}

/// The event as ingested: a terminal that names no status ends its turn as failed.
pub fn with_status(event: &Value) -> Cow<'_, Value> {
    if event["type"] == "turn.terminal" && !event["status"].is_string() {
        let mut missing_status = event.clone();
        missing_status["status"] = json!("failed");
        Cow::Owned(missing_status)
    } else {
        Cow::Borrowed(event)
    }
}

/// The event as the run that has the root thread now holds it, until its turn ends. A turn of an
/// earlier run that ends only now, as one that outlived its run, reports the thread as that run
/// leaves it: idle, and last run by it. The thread keeps the rest of what it says.
pub fn as_run_holds<'a>(run: &Run, event: Cow<'a, Value>) -> Cow<'a, Value> {
    let ordinal = run.run["ordinal"].as_i64();
    let last = event["providerThread"]["lastRunOrdinal"].as_i64();
    let earlier = last.is_some_and(|last| ordinal.is_some_and(|ordinal| last < ordinal));
    if !earlier || !root_thread_update(run, &event) {
        return event;
    }
    let mut held = event.into_owned();
    held["providerThread"]["lastRunOrdinal"] = json!(ordinal);
    if held["providerThread"]["status"] == "idle" {
        held["providerThread"]["status"] = json!("active");
    }
    Cow::Owned(held)
}

/// The run's own provider turn, when the event reports it running.
pub fn opened_turn<'a>(run: &Run, event: &'a Value) -> Option<&'a str> {
    let turn = &event["providerTurn"];
    (event["type"] == "provider_turn.updated"
        && turn["status"] == "running"
        && turn["runAttemptId"] == run.attempt_id())
    .then(|| turn["id"].as_str())
    .flatten()
}

/// The attempt of a provider turn that starts running, which takes the steers parked for it.
pub fn started_attempt(event: &Value) -> Option<String> {
    if event["type"] == "provider_turn.updated" && event["providerTurn"]["status"] == "running" {
        event["providerTurn"]["runAttemptId"]
            .as_str()
            .map(str::to_owned)
    } else {
        None
    }
}

/// The streaming assistant text or reasoning the filter holds back, whose position is reserved
/// at once so it keeps its place among items that began after it.
pub fn held_streaming_item(event: &Value) -> Option<&Value> {
    (event["type"] == "turn_item.updated"
        && matches!(
            event["turnItem"]["type"].as_str(),
            Some("assistant_message" | "reasoning")
        )
        && event["turnItem"]["streaming"] == true)
        .then(|| &event["turnItem"])
}

/// `routeEvent`: whether the run takes the event. A child another run took over stops counting
/// here.
pub fn route(
    routing: &mut Routing,
    children: &mut Children,
    failed_turn_id: &str,
    identity: &Identity<'_>,
    event: &Value,
) -> bool {
    // A turn that failed to start ends with the terminal its start published, which names no
    // provider turn the session reported. Upstream settles that run with it directly
    // (`makeFailedTerminalEvent`), not through `routeProviderEvent`.
    if event["type"] == "turn.terminal" && event["providerTurnId"].as_str() == Some(failed_turn_id)
    {
        routing.root_turn_ended = true;
        return true;
    }
    let child = event["subagent"]["childThreadId"].as_str();
    let owned_before = event["type"] == "subagent.updated"
        && child.is_some_and(|child| routing.owned_thread_ids.contains(child));
    let accepted = routing.route(event, identity);
    if owned_before && child.is_some_and(|child| !routing.owned_thread_ids.contains(child)) {
        children.detach(&event["subagent"], routing);
    }
    accepted
}

/// Whether the event updates the run's root provider thread.
pub fn root_thread_update(run: &Run, event: &Value) -> bool {
    event["type"] == "provider_thread.updated"
        && event["providerThread"]["id"] == run.provider_thread_id.as_str()
}

/// Whether a root provider thread's update reports background work left.
pub fn reports_pending_work(event: &Value) -> bool {
    event["pendingBackgroundWork"] == true
        || event["providerThread"]["pendingBackgroundTasks"]
            .as_array()
            .is_some_and(|tasks| !tasks.is_empty())
}

/// The adapter's provider thread as upstream holds it in process. The bridge decodes the turn's
/// input, which adds `pendingBackgroundTasks` and `goal` to a running thread that had neither, and
/// the adapter spreads that thread into its updates. Upstream's adapter gets the thread
/// undecoded, so a default the running thread lacked is not there. Claude's adapter sets both on
/// every thread it reports (its task list, and the goal it tracks from the turn's input,
/// `goalsByNativeThread`), so its thread stays as it came.
pub fn adapter_thread(run: &Run, thread: &Value) -> Record {
    let mut thread = thread.as_object().cloned().unwrap_or_default();
    if thread.get("driver").and_then(Value::as_str) == Some("claudeAgent") {
        return thread;
    }
    for (key, default) in [("pendingBackgroundTasks", json!([])), ("goal", Value::Null)] {
        if !run.provider_thread.contains_key(key) && thread.get(key) == Some(&default) {
            thread.shift_remove(key);
        }
    }
    thread
}

/// `writeIfProviderThreadOwner`: from the stored run's active attempt and the provider thread's
/// last run, whether the run still owns its provider thread. `None` when neither row is found.
pub fn owns_provider_thread(run: &Run, stored: Option<(Option<&str>, Option<i64>)>) -> bool {
    stored.is_some_and(|(attempt, ordinal)| {
        attempt == Some(run.attempt_id()) && ordinal == run.run["ordinal"].as_i64()
    })
}

/// Whether a stored terminal reached a usage limit, which calls for a new reading of the
/// instance's limits.
pub fn usage_limit_reached(delivered: &Value) -> bool {
    delivered["type"] == "turn.terminal"
        && delivered["status"] == "failed"
        && delivered["failure"]["class"] == "usage_limit"
}

/// Whether an idle flush drops a held snapshot: settling the root run closed its messages, so
/// only children may still stream.
pub fn closed_by_settlement(run: &Run, finalized: bool, event: &Value) -> bool {
    let thread = match event["type"].as_str() {
        Some("message.updated") => &event["message"]["threadId"],
        _ => &event["turnItem"]["threadId"],
    };
    finalized && thread == run.thread_id.as_str()
}

/// `shouldStopProviderEventIngestion`: the root turn ended and the turns it drives settled, and
/// no background work it tracks or its provider thread reports is left. `owner_lost` is whether
/// the run's ownership of its provider thread moved on, `pending_work` whether the root thread's
/// last snapshot reported background work.
pub fn should_stop(
    terminal: Option<&Value>,
    children: &Children,
    owner_lost: bool,
    pending_work: bool,
) -> bool {
    let Some(terminal) = terminal else {
        return false;
    };
    if !children.agent_turns_settled(terminal) {
        return false;
    }
    if terminal["status"] != "completed" && !children::children_continue(terminal) {
        // A failed turn can leave background work running in a live provider process.
        return terminal["status"] != "failed" || owner_lost || !pending_work;
    }
    // A run whose ownership moved on still waits for its own children's late reports.
    if children.holds_stream() {
        return false;
    }
    owner_lost || !pending_work
}

/// Whether the run leaves its provider thread unusable: its terminal broke it, or the thread
/// reported an error. Its session then forgets it had the thread loaded.
pub fn broken(terminal: Option<&Value>, latest_provider_thread: &Record) -> bool {
    terminal.is_some_and(|terminal| terminal["threadDisposition"] == "broken")
        || latest_provider_thread["status"] == "error"
}

/// Why a run's ingestion ended without its terminal: the server failed to process the events
/// (`unprocessed`), or the provider's stream ended.
pub fn ended_early_message(unprocessed: bool) -> &'static str {
    if unprocessed {
        "The server could not process the provider's turn events."
    } else {
        "Provider event stream ended without a root terminal."
    }
}

/// The terminal that settles a run whose ingestion ended early, so it never stays running.
pub fn ended_early(run: &Run, message: &str) -> Value {
    json!({
        "type": "turn.terminal",
        "driver": run.provider_thread["driver"],
        "status": "failed",
        "providerThreadId": run.provider_thread_id,
        "providerTurnId": format!("ingest-failure:{}", run.id()),
        "failureItemOrdinal": 1,
        "threadDisposition": "reusable",
        "failure": { "class": "unknown", "message": message, "code": null, "retryable": null },
    })
}

/// The status a terminal settles its run with.
pub fn status(terminal: &Value) -> &str {
    terminal["status"].as_str().unwrap_or("failed")
}

/// Whether the terminal ends the child work the run holds open: an interrupted, failed or
/// cancelled turn does, unless its child turns go on.
pub fn ends_open_children(terminal: &Value) -> bool {
    children::ends_children(status(terminal)) && !children::children_continue(terminal)
}

/// The ids and the failure shape a settlement derives, which `tern-server-threads` hands in.
pub struct Derive {
    /// `derive.runSignalTurnItem`.
    pub run_signal_item: fn(&str, &str) -> String,
    /// `derive.turnItemFromProviderItem`.
    pub provider_item: fn(&str, &str) -> String,
    /// The standard failure shape of a terminal's failure.
    pub failure: fn(&Value) -> Value,
}

/// What a running run settles with.
pub struct Settled<'a> {
    pub terminal: &'a Value,
    /// The adapter's last stored root thread.
    pub latest_provider_thread: &'a Record,
    /// The child work the run held open, which the terminal ends when `ends_open_children`.
    pub open: &'a Open,
    /// The root thread's tool calls only the lost process could end, as stored and still open.
    pub lost_calls: Vec<Record>,
    /// The reason Stop gave an interrupted run.
    pub interrupt_request: Option<String>,
    pub completed_at: &'a str,
}

/// `writeFinalRunEvents`: the child work the turn ends, the lost process's tool calls, the
/// attempt, why the run stopped, a failed turn's error item, the run, its root node and its
/// provider thread, settled with the turn's status.
pub fn final_events(run: &Run, settled: Settled<'_>, derive: &Derive) -> Vec<Domain> {
    let Settled {
        terminal,
        latest_provider_thread,
        open,
        lost_calls,
        interrupt_request,
        completed_at,
    } = settled;
    let status = status(terminal);
    let finish = |payload: &Record| {
        let mut payload = payload.clone();
        payload.insert("status".into(), json!(status));
        payload.insert("completedAt".into(), json!(completed_at));
        payload
    };
    let attempt = finish(&run.attempt);
    let mut finished_run = finish(&run.run);
    finished_run.shift_remove("delegatedCompletion");
    if status == "failed" {
        finished_run.insert("failure".into(), (derive.failure)(&terminal["failure"]));
    }
    let mut root = finish(&run.root_node);
    root.insert("checkpointScopeId".into(), json!(run.scope_id));
    let mut provider_thread = latest_provider_thread.clone();
    let thread_status = if terminal["threadDisposition"] == "broken" {
        "error"
    } else {
        "idle"
    };
    provider_thread.insert("status".into(), json!(thread_status));
    provider_thread.insert("updatedAt".into(), json!(completed_at));
    let run_scoped = |kind: &'static str, payload: Record| Domain {
        kind,
        thread_id: run.thread_id.clone(),
        run_id: Some(run.id().to_owned()),
        node_id: Some(run.root_id().to_owned()),
        provider_instance_id: Some(run.instance_id.clone()),
        occurred_at: completed_at.to_owned(),
        payload,
        ..Domain::default()
    };
    // A run signal item: why the run stopped, after its attempt settles.
    let signal = |signal: &str,
                  parent: Value,
                  status: &str,
                  title: &str,
                  kind: &str,
                  fields: &[(&str, Value)]| {
        let mut item = ordered(&[
            ("id", json!((derive.run_signal_item)(run.id(), signal))),
            ("threadId", json!(run.thread_id)),
            ("runId", json!(run.id())),
            ("nodeId", json!(run.root_id())),
            ("providerThreadId", json!(run.provider_thread_id)),
            ("providerTurnId", run.root_node["providerTurnId"].clone()),
            ("nativeItemRef", Value::Null),
            ("parentItemId", parent),
            (
                "ordinal",
                json!(run.run["ordinal"].as_i64().unwrap_or(0) * 100 + 98),
            ),
            ("status", json!(status)),
            ("title", json!(title)),
            ("startedAt", json!(completed_at)),
            ("completedAt", json!(completed_at)),
            ("updatedAt", json!(completed_at)),
            ("type", json!(kind)),
        ]);
        for (key, value) in fields {
            item.insert((*key).to_owned(), value.clone());
        }
        run_scoped("turn-item.updated", item)
    };
    let mut events = if ends_open_children(terminal) && !open.is_empty() {
        children::cascade(&run.owner(), open, status, completed_at)
    } else {
        Vec::new()
    };
    // `interruptLostToolCalls`: tool calls on the root thread only the lost process could end.
    events.extend(
        lost_calls
            .into_iter()
            .map(|item| lost_tool_call(run, item, completed_at)),
    );
    events.push(run_scoped("run-attempt.updated", attempt));
    if status == "interrupted" {
        // The reason Stop gave, else the provider's.
        let reason = interrupt_request
            .or_else(|| terminal["reason"].as_str().map(str::to_owned))
            .unwrap_or_else(|| STOPPED_BY_PROVIDER.to_owned());
        events.push(signal(
            "interrupt-result",
            json!((derive.run_signal_item)(run.id(), "interrupt-request")),
            "interrupted",
            "Interrupted",
            "run_interrupt_result",
            &[("message", json!(reason))],
        ));
    }
    if status == "completed"
        && let Some(reason) = terminal["reason"].as_str()
    {
        events.push(signal(
            "provider-stop-reason",
            Value::Null,
            "completed",
            "Stopped by the provider",
            "system_notice",
            &[("level", json!("warning")), ("message", json!(reason))],
        ));
    }
    if status == "failed" && terminal["failureItemPersisted"] == false {
        events.push(run_scoped(
            "turn-item.updated",
            ingest::failure_item(
                (&run.thread_id, run.id(), run.root_id()),
                terminal,
                (derive.failure)(&terminal["failure"]),
                derive.provider_item,
                completed_at,
            ),
        ));
    }
    events.extend([
        run_scoped("run.updated", finished_run),
        run_scoped("node.updated", root),
        Domain {
            kind: "provider-thread.updated",
            thread_id: run.thread_id.clone(),
            provider_instance_id: Some(run.instance_id.clone()),
            occurred_at: completed_at.to_owned(),
            payload: provider_thread,
            ..Domain::default()
        },
    ]);
    events
}

/// Whether a settled run calls for a new reading of its instance's limits, counted from its
/// start: a completed one does.
pub fn refreshes_usage(status: &str) -> bool {
    status == "completed"
}

/// The `checkpoint.capture` effect a settled run queues, with its command's id: a completed,
/// interrupted or cancelled run records its checkpoint, a failed one does not.
pub fn checkpoint(run: &Run, status: &str) -> Option<(String, Effect)> {
    matches!(status, "completed" | "interrupted" | "cancelled").then(|| {
        (
            format!("command:effect:checkpoint.capture:{}", run.id()),
            Effect {
                id: format!("effect:checkpoint.capture:{}", run.id()),
                request: json!({
                    "type": "checkpoint.capture",
                    "runId": run.id(),
                    "scopeId": run.scope_id,
                }),
            },
        )
    })
}

/// Whether a run that settled with `status` retries a continuation that failed to start, which
/// still owes the turn.
pub fn retries_continuation(status: Option<&str>) -> bool {
    status == Some("failed")
}

/// Whether the queue behind a run that settled with `status` starts at once, and if so whether
/// it starts after a failed run (`Some(true)`). A completed run's queue starts once its
/// checkpoint is recorded, and a run that never settled starts none.
pub fn queue_now(status: Option<&str>) -> Option<bool> {
    status
        .filter(|status| *status != "completed")
        .map(|status| status == "failed")
}

/// A tool call the lost process left open, interrupted.
pub fn lost_tool_call(run: &Run, mut item: Record, at: &str) -> Domain {
    item.insert("status".into(), json!("interrupted"));
    item.insert("completedAt".into(), json!(at));
    item.insert("updatedAt".into(), json!(at));
    Domain {
        kind: "turn-item.updated",
        thread_id: item["threadId"]
            .as_str()
            .unwrap_or(&run.thread_id)
            .to_owned(),
        run_id: Some(item["runId"].as_str().unwrap_or(run.id()).to_owned()),
        node_id: item["nodeId"].as_str().map(str::to_owned),
        provider_instance_id: Some(run.instance_id.clone()),
        occurred_at: at.to_owned(),
        payload: item,
        ..Domain::default()
    }
}

/// The open items of `child`'s thread the run tracks, which end with its subagent.
pub fn child_items(open: &Open, child: &str) -> Vec<String> {
    open.child_turn_items
        .iter()
        .filter(|(_, item)| item["threadId"] == child)
        .map(|(id, _)| id.clone())
        .collect()
}

/// The open nodes the run tracks of subagent `id` and of its child thread.
pub fn subagent_nodes(open: &Open, id: &str, child: Option<&str>) -> Vec<String> {
    open.nodes
        .iter()
        .filter(|(node_id, node)| {
            node_id.as_str() == id || (child.is_some() && node["threadId"].as_str() == child)
        })
        .map(|(node_id, _)| node_id.clone())
        .collect()
}

/// A native subagent that outlived its root run, with its work as stored and still open.
pub struct Outlived {
    pub subagent: Value,
    /// The run's item for it, if one is stored open.
    pub item: Option<Record>,
    /// The open items of its child thread (`child_items`).
    pub child_items: Vec<Record>,
    /// Its open nodes and its child thread's (`subagent_nodes`).
    pub nodes: Vec<Value>,
}

/// `endWorkLostAfterRootRun` for one subagent: it fails with the provider's process, with its
/// item, nodes and child thread's items.
pub fn end_outlived(run: &Run, outlived: Outlived, at: &str) -> Vec<Domain> {
    let Outlived {
        subagent,
        item,
        child_items,
        nodes,
    } = outlived;
    let id = subagent["id"].as_str().unwrap_or_default().to_owned();
    let child = subagent["childThreadId"].as_str().map(str::to_owned);
    let mut single = Open::default();
    single.subagents.insert(id.clone(), subagent);
    if let Some(stored) = item.filter(|stored| stored.get("type") == Some(&json!("subagent"))) {
        single.turn_items.insert(id, Value::Object(stored));
    }
    if let Some(child) = child {
        for item in child_items {
            let key = item["id"].as_str().unwrap_or_default().to_owned();
            single.child_turn_items.insert(key, Value::Object(item));
        }
        single.linked_child_thread_ids.push(child);
    }
    for node in nodes {
        let key = node["id"].as_str().unwrap_or_default().to_owned();
        single.nodes.insert(key, node);
    }
    children::cascade(&run.owner(), &single, "failed", at)
}
