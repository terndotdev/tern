//! `RunExecutionService.startRootRun` after the turn started: the session's events, ingested as
//! the run's, until the turn ends and the run is settled.
//!
//! Each event first passes the streaming filter (`stream`). Snapshots (nodes, messages, turn
//! items, plans) go to the commit batcher until the root turn ends; every other event is a
//! control, which waits for the stream's queued snapshots, then writes alone. A held streaming
//! item takes its position at once, so it keeps its place among items that began after it. The
//! root provider thread's updates are written only while the run is current, and after the
//! terminal only while the run still owns the thread. `turn.terminal` settles the run
//! (`writeFinalRunEvents`) and queues its checkpoint.
//!
//! An interrupted run gets its interrupt result, with the reason Stop gave or the provider's, and
//! a completed run the provider stopped its reason. A run that ended lets the next queued run
//! start (`queue`): at once, or once its checkpoint is recorded when it completed.
//!
//! Each run takes from its session's events only its own (`children::Routing`): its turn's, and
//! those of the provider-native subagents it launched, whose child work it tracks
//! (`children::Children`). A run whose turn completed keeps ingesting until its subagents settle;
//! one that is interrupted, fails or is cancelled ends them with it.
//!
//! Not ported: inherited background items of earlier runs and workspace handoffs.

use std::collections::{HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tern_server_provider::failure::terminal_failure;
use tokio::sync::oneshot;

use super::batch::{Batch, Outcome, Priority};
use super::children::{self, Children, Identity, Routing};
use super::ids;
use super::ingest::{self, Input};
use super::schemas::ordered;
use super::start::{run_current, write_events};
use super::stream::{Filter, Mode};
use super::write::{self, Domain, Writer};
use super::{Session, Turns};
use crate::threads::decide::Effect;
use crate::threads::thread::iso;

#[cfg(test)]
mod tests;

/// `RUN_STOPPED_BY_PROVIDER_REASON`.
const STOPPED_BY_PROVIDER: &str = "Stopped by the provider";

/// The most snapshots a stream holds before it waits for their outcomes.
const MAX_PENDING: usize = 64;

/// The run under way, as the running transition wrote it.
#[derive(Clone)]
pub(super) struct Run {
    pub thread_id: String,
    pub run: Map<String, Value>,
    pub attempt: Map<String, Value>,
    pub root_node: Map<String, Value>,
    pub scope_id: String,
    pub provider_thread_id: String,
    pub provider_thread: Map<String, Value>,
    pub instance_id: String,
    pub session_id: String,
    pub delegated: bool,
    /// The child threads and provider threads of the thread's completed native subagents,
    /// which this run takes if the provider resumes them.
    pub related_threads: Vec<String>,
    pub related_provider_threads: Vec<String>,
}

impl Run {
    fn reload(&self, transaction: &Transaction<'_>) -> rusqlite::Result<Self> {
        use super::start::payload;
        let load = |table, key, id| {
            payload(transaction, table, key, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)
        };
        Ok(Self {
            run: load("runs", "run_id", self.id())?,
            attempt: load("run_attempts", "attempt_id", self.attempt_id())?,
            root_node: load("nodes", "node_id", self.root_id())?,
            provider_thread: load(
                "provider_threads",
                "provider_thread_id",
                &self.provider_thread_id,
            )?,
            ..self.clone()
        })
    }

    fn id(&self) -> &str {
        self.run["id"].as_str().unwrap_or_default()
    }

    fn root_id(&self) -> &str {
        self.root_node["id"].as_str().unwrap_or_default()
    }

    fn attempt_id(&self) -> &str {
        self.attempt["id"].as_str().unwrap_or_default()
    }

    fn identity(&self) -> Identity<'_> {
        Identity {
            thread_id: &self.thread_id,
            run_id: self.id(),
            attempt_id: self.attempt_id(),
            provider_thread_id: &self.provider_thread_id,
        }
    }

    fn owner(&self) -> children::Owner<'_> {
        children::Owner {
            thread_id: &self.thread_id,
            run_id: self.id(),
            provider_instance_id: &self.instance_id,
        }
    }

    fn input(&self) -> Input<'_> {
        Input {
            thread_id: &self.thread_id,
            run_id: Some(self.id()),
            node_id: Some(self.root_id()),
            provider_instance_id: &self.instance_id,
        }
    }
}

/// What ingestion keeps between events.
struct State {
    /// `latestProviderThread`: the adapter's last stored root thread, as it sent it.
    latest_provider_thread: Map<String, Value>,
    root_terminal_seen: bool,
    finalized: bool,
    terminal: Option<Value>,
    owner_lost: bool,
    /// The root thread's last snapshot reported background work.
    pending_work: bool,
    filter: Filter,
    /// Held streaming items whose position is reserved.
    reserved: HashSet<String>,
    /// Finalization settled the run's items; a held snapshot must not reopen them.
    idle_closed: bool,
    /// The checkpoint effect finalization queued.
    queued_effects: bool,
    /// Which of the session's events are this run's.
    routing: Routing,
    /// The child work its turn started.
    children: Children,
    /// The provider's process is gone, so the run's open tool calls end with it.
    runtime_lost: bool,
    /// The provider turn the terminal of a turn that failed to start names.
    failed_turn_id: String,
    /// A stored terminal calls for a new reading of the instance's limits.
    refresh_usage: Option<UsageRefresh>,
}

enum UsageRefresh {
    Completed,
    LimitReached,
}

fn lock(state: &Mutex<State>) -> rusqlite::Result<MutexGuard<'_, State>> {
    state.lock().map_err(|_| {
        rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ABORT),
            Some("the provider run state is poisoned".to_owned()),
        )
    })
}

/// The entity key of a snapshot the batcher takes, or `None` for a control.
fn snapshot_key(event: &Value) -> Option<String> {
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

/// Starts ingesting the session's events for `run`, from now on.
pub(super) fn execute(turns: Arc<Turns>, session: Arc<Session>, run: Run, mode: Mode) {
    let started = Instant::now();
    let events = session.hub.subscribe();
    session
        .consumers
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    tokio::spawn(consume(
        turns,
        session,
        Arc::new(run),
        mode,
        events,
        started,
    ));
}

/// `routeEvent`: whether the run takes the event. A child another run took over stops counting
/// here.
fn route(state: &mut State, run: &Run, event: &Value) -> bool {
    // A turn that failed to start ends with the terminal its start published (`start.rs`), which
    // names no provider turn the session reported. Upstream settles that run with it directly
    // (`makeFailedTerminalEvent`), not through `routeProviderEvent`.
    if event["type"] == "turn.terminal"
        && event["providerTurnId"].as_str() == Some(state.failed_turn_id.as_str())
    {
        state.routing.root_turn_ended = true;
        return true;
    }
    let identity = run.identity();
    let child = event["subagent"]["childThreadId"].as_str();
    let owned_before = event["type"] == "subagent.updated"
        && child.is_some_and(|child| state.routing.owned_thread_ids.contains(child));
    let accepted = state.routing.route(event, &identity);
    if owned_before && child.is_some_and(|child| !state.routing.owned_thread_ids.contains(child)) {
        let State {
            routing, children, ..
        } = state;
        children.detach(&event["subagent"], routing);
    }
    accepted
}

/// What wakes the stream.
enum Signal {
    Event(Value),
    IdleFlush,
    End,
}

fn initial_state(run: &Run, driver: &str, mode: Mode) -> State {
    State {
        latest_provider_thread: run.provider_thread.clone(),
        root_terminal_seen: false,
        finalized: false,
        terminal: None,
        owner_lost: false,
        pending_work: false,
        filter: Filter::new(mode),
        reserved: HashSet::new(),
        idle_closed: false,
        queued_effects: false,
        routing: Routing::new(
            &run.identity(),
            run.attempt["providerTurnId"].as_str().map(str::to_owned),
            run.related_threads.clone(),
            run.related_provider_threads.clone(),
        ),
        children: Children::default(),
        runtime_lost: false,
        failed_turn_id: ids::failed_provider_turn(driver, &run.attempt),
        refresh_usage: None,
    }
}

async fn consume(
    turns: Arc<Turns>,
    session: Arc<Session>,
    run: Arc<Run>,
    mode: Mode,
    mut events: tokio::sync::mpsc::UnboundedReceiver<Value>,
    started: Instant,
) {
    let state = Arc::new(Mutex::new(initial_state(&run, &session.driver, mode)));
    let stream = turns.batcher.stream(Some(Priority {
        thread_id: run.thread_id.clone(),
        delegated: run.delegated,
    }));
    let mut pending: VecDeque<oneshot::Receiver<Outcome>> = VecDeque::new();
    let ingestion: Result<(), String> = async {
        loop {
            let flush_at = {
                let state = lock(&state).map_err(|error| error.to_string())?;
                if state.idle_closed {
                    None
                } else {
                    state.filter.next_idle_flush_at()
                }
            };
            let signal = tokio::select! {
                event = events.recv() => event.map_or(Signal::End, Signal::Event),
                () = sleep_until(flush_at), if flush_at.is_some() => Signal::IdleFlush,
            };
            let batched = match &signal {
                Signal::Event(event)
                    if turns.batcher.enabled()
                        && !lock(&state)
                            .map_err(|error| error.to_string())?
                            .root_terminal_seen =>
                {
                    snapshot_key(event)
                }
                _ => None,
            };
            if let (Some(key), Signal::Event(event)) = (batched, &signal) {
                let routed = {
                    let mut held = lock(&state).map_err(|error| error.to_string())?;
                    route(&mut held, &run, event)
                };
                if !routed {
                    continue;
                }
                let bytes = event.to_string().len();
                let (run, state, event) = (run.clone(), state.clone(), event.clone());
                let work = Box::new(move |transaction: &Transaction<'_>, batch: &mut Batch| {
                    let mut held = lock(&state)?;
                    process(transaction, batch, &run, &mut held, &event)
                });
                pending.push_back(stream.enqueue(key, bytes, work).await);
                if pending.len() >= MAX_PENDING
                    && let Err(error) = settle(&mut pending, 1).await
                {
                    return Err(error);
                }
                continue;
            }
            // A control waits for the stream's queued snapshots.
            if !pending.is_empty() {
                stream.set_finishing(true);
            }
            let settled = settle(&mut pending, usize::MAX).await;
            stream.set_finishing(false);
            settled?;
            // A turn that starts running takes the steers parked for it.
            let started_attempt = match &signal {
                Signal::Event(event)
                    if event["type"] == "provider_turn.updated"
                        && event["providerTurn"]["status"] == "running" =>
                {
                    event["providerTurn"]["runAttemptId"]
                        .as_str()
                        .map(str::to_owned)
                }
                _ => None,
            };
            let written = match signal {
                Signal::End => break,
                Signal::Event(event) => {
                    let routed = {
                        let mut held = lock(&state).map_err(|error| error.to_string())?;
                        route(&mut held, &run, &event)
                    };
                    if routed {
                        control(
                            &turns,
                            &run,
                            &state,
                            move |transaction, batch, run, state| {
                                process(transaction, batch, run, state, &event)
                            },
                        )
                        .await
                    } else {
                        Ok(())
                    }
                }
                Signal::IdleFlush => control(&turns, &run, &state, flush_idle).await,
            };
            written?;
            // Once the terminal is stored, as upstream's `ProviderEventIngestor` does, so the limits
            // show without waiting for the next provider check.
            if let Some(refresh) = lock(&state)
                .map_err(|error| error.to_string())?
                .refresh_usage
                .take()
                && let Some(providers) = turns.providers()
            {
                let since = matches!(refresh, UsageRefresh::Completed).then_some(started);
                tokio::spawn(providers.refresh_usage(&run.instance_id, since));
            }
            if let Some(attempt) = started_attempt {
                turns.deliver_parked_steers(&run.thread_id, &attempt);
            }
            if should_stop(&*lock(&state).map_err(|error| error.to_string())?) {
                break;
            }
            // A run that keeps reading for background work has ended its turn: its checkpoint, and
            // the queue behind it, do not wait for that work, as upstream's effect worker does not.
            if std::mem::take(
                &mut lock(&state)
                    .map_err(|error| error.to_string())?
                    .queued_effects,
            ) {
                turns.run_effects_later(&run.thread_id);
            }
        }
        Ok(())
    }
    .await;
    drop(stream);
    drop(events);
    let lost = session.lost.load(std::sync::atomic::Ordering::SeqCst);
    let (state, ended, finalized, broken, poisoned) = match lock(&state) {
        Ok(mut held) => {
            held.runtime_lost = lost;
            let broken = held
                .terminal
                .as_ref()
                .is_some_and(|terminal| terminal["threadDisposition"] == "broken")
                || held.latest_provider_thread["status"] == "error";
            (
                state.clone(),
                held.terminal.is_none(),
                held.finalized,
                broken,
                false,
            )
        }
        Err(error) => {
            tracing::error!(run = run.id(), %error, "rebuilding the failure path from the stored run");
            let mut fresh = initial_state(&run, &session.driver, mode);
            fresh.runtime_lost = lost;
            (Arc::new(Mutex::new(fresh)), true, false, true, true)
        }
    };
    if broken {
        match session.loaded.lock() {
            Ok(mut loaded) => {
                loaded.remove(&run.thread_id);
            }
            Err(_) => tracing::error!(
                session = session.id,
                "the loaded provider thread registry is poisoned"
            ),
        }
    }
    if lost && finalized {
        let written = control(&turns, &run, &state, end_work_lost).await;
        if let Err(error) = written {
            tracing::warn!(run = run.id(), %error, "work lost with the provider was not ended");
        }
    }
    if ended || ingestion.is_err() {
        // A lost session or a failed write: the run would never settle.
        let message = if ingestion.is_err() || poisoned {
            "The server could not process the provider's turn events."
        } else {
            "Provider event stream ended without a root terminal."
        };
        tracing::warn!(run = run.id(), message, "a run's ingestion ended early");
        let terminal = json!({
            "type": "turn.terminal",
            "driver": run.provider_thread["driver"],
            "status": "failed",
            "providerThreadId": run.provider_thread_id,
            "providerTurnId": format!("ingest-failure:{}", run.id()),
            "failureItemOrdinal": 1,
            "threadDisposition": "reusable",
            "failure": { "class": "unknown", "message": message, "code": null, "retryable": null },
        });
        let written = control(
            &turns,
            &run,
            &state,
            move |transaction, batch, run, state| {
                // A run something else ended, as a delete cancels it, stays as it ended.
                if !run_current(
                    transaction,
                    &run.thread_id,
                    run.id(),
                    run.attempt_id(),
                    "running",
                )? {
                    return Ok(());
                }
                // The previous transaction may have rolled back after setting this flag.
                state.finalized = false;
                if poisoned {
                    let stored = run.reload(transaction)?;
                    state.latest_provider_thread = stored.provider_thread.clone();
                    process(transaction, batch, &stored, state, &terminal)
                } else {
                    process(transaction, batch, run, state, &terminal)
                }
            },
        )
        .await;
        if let Err(error) = written {
            tracing::warn!(run = run.id(), %error, "a run could not be settled");
        }
    }
    // Another run may still ingest the session's events, and keeps it busy.
    if session
        .consumers
        .fetch_sub(1, std::sync::atomic::Ordering::SeqCst)
        == 1
    {
        turns.mark_idle(&run.thread_id, &session);
    }
    let (queued_effects, status) = {
        let Ok(state) = lock(&state) else {
            tracing::error!(
                run = run.id(),
                "the provider run state was poisoned during settlement"
            );
            return;
        };
        let status = state
            .terminal
            .as_ref()
            .and_then(|terminal| terminal["status"].as_str())
            .map(str::to_owned);
        (state.queued_effects, status)
    };
    // Before its queue moves: a continuation that failed to start still owes the turn.
    if status.as_deref() == Some("failed") {
        turns.retry_continuation_start(&run.thread_id, run.id());
    }
    // A completed run's queue starts once its checkpoint is recorded.
    if let Some(status) = status.filter(|status| status != "completed") {
        let options = super::queue::Options {
            failed_run_id: (status == "failed").then(|| run.id().to_owned()),
            ended_run_id: Some(run.id().to_owned()),
            ..Default::default()
        };
        let (starter, thread_id) = (turns.clone(), run.thread_id.clone());
        let _ =
            tokio::task::spawn_blocking(move || starter.start_queued(&thread_id, &options)).await;
    }
    if queued_effects {
        turns.run_effects_later(&run.thread_id);
    }
}

async fn sleep_until(at: Option<i64>) {
    let Some(at) = at else {
        return std::future::pending().await;
    };
    let wait = at - Timestamp::now().as_millisecond();
    if wait > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(wait.unsigned_abs())).await;
    }
}

/// Waits for up to `count` queued snapshots, in order.
async fn settle(
    pending: &mut VecDeque<oneshot::Receiver<Outcome>>,
    count: usize,
) -> Result<(), String> {
    for _ in 0..count {
        let Some(next) = pending.pop_front() else {
            break;
        };
        match next.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err("a queued snapshot was dropped".to_owned()),
        }
    }
    Ok(())
}

/// Runs a control's work in its own transaction, off the async threads.
async fn control(
    turns: &Arc<Turns>,
    run: &Arc<Run>,
    state: &Arc<Mutex<State>>,
    work: impl FnOnce(&Transaction<'_>, &mut Batch, &Run, &mut State) -> rusqlite::Result<()>
    + Send
    + 'static,
) -> Result<(), String> {
    let (db, run, state) = (turns.db.clone(), run.clone(), state.clone());
    tokio::task::spawn_blocking(move || {
        db.write(|transaction| {
            let mut batch = Batch::default();
            catch_unwind(AssertUnwindSafe(|| {
                let mut state = lock(&state)?;
                work(transaction, &mut batch, &run, &mut state)?;
                batch.finish(transaction)
            }))
            .unwrap_or(Err(rusqlite::Error::UnwindingPanic))
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// `shouldStopProviderEventIngestion`: the root turn ended and the turns it drives settled, and
/// no background work it tracks or its provider thread reports is left.
fn should_stop(state: &State) -> bool {
    let Some(terminal) = &state.terminal else {
        return false;
    };
    if !state.children.agent_turns_settled(terminal) {
        return false;
    }
    if terminal["status"] != "completed" && !children::children_continue(terminal) {
        // A failed turn can leave background work running in a live provider process.
        return terminal["status"] != "failed" || state.owner_lost || !state.pending_work;
    }
    // A run whose ownership moved on still waits for its own children's late reports.
    if state.children.holds_stream() {
        return false;
    }
    state.owner_lost || !state.pending_work
}

/// `ingestEvent`: one event of the stream, in the caller's transaction.
fn process(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    run: &Run,
    state: &mut State,
    event: &Value,
) -> rusqlite::Result<()> {
    let mut missing_status;
    let event = if event["type"] == "turn.terminal" && !event["status"].is_string() {
        missing_status = event.clone();
        missing_status["status"] = json!("failed");
        &missing_status
    } else {
        event
    };
    let now = Timestamp::now().as_millisecond();
    let delivered = state.filter.filter(event, now);
    let mut stored = 0;
    if let Some(delivered) = &delivered {
        stored = ingest_delivered(transaction, batch, run, state, event, delivered)?;
    } else if event["type"] == "turn_item.updated"
        && matches!(
            event["turnItem"]["type"].as_str(),
            Some("assistant_message" | "reasoning")
        )
        && event["turnItem"]["streaming"] == true
    {
        let item = &event["turnItem"];
        let id = item["id"].as_str().unwrap_or_default();
        if !state.reserved.contains(id) {
            write::allocate(
                transaction,
                item["threadId"].as_str().unwrap_or(&run.thread_id),
                id,
                item["runId"].as_str(),
                None,
                false,
            )?;
            state.reserved.insert(id.to_owned());
        }
    }
    if event["type"] == "provider_thread.updated"
        && event["providerThread"]["id"] == run.provider_thread_id.as_str()
        && stored > 0
    {
        state.latest_provider_thread = adapter_thread(run, &event["providerThread"]);
        state.pending_work = event["pendingBackgroundWork"] == true
            || event["providerThread"]["pendingBackgroundTasks"]
                .as_array()
                .is_some_and(|tasks| !tasks.is_empty());
    }
    if event["type"] == "turn.terminal" {
        state.terminal = Some(event.clone());
        state.root_terminal_seen = true;
        finalize(transaction, batch, run, state, event)?;
    }
    let State {
        routing, children, ..
    } = state;
    children.track(event, delivered.is_some(), &run.identity(), routing);
    Ok(())
}

/// The adapter's provider thread as upstream holds it in process. The bridge decodes the turn's
/// input, which adds `pendingBackgroundTasks` and `goal` to a running thread that had neither, and
/// the adapter spreads that thread into its updates. Upstream's adapter gets the thread
/// undecoded, so a default the running thread lacked is not there. Claude's adapter sets both on
/// every thread it reports (its task list, and the goal it tracks from the turn's input,
/// `goalsByNativeThread`), so its thread stays as it came.
fn adapter_thread(run: &Run, thread: &Value) -> Map<String, Value> {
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

/// `ingestDelivered`: the event's domain events, with the root provider thread's guard. Returns
/// how many were stored.
fn ingest_delivered(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    run: &Run,
    state: &mut State,
    event: &Value,
    delivered: &Value,
) -> rusqlite::Result<usize> {
    let mut events = ingest::normalize(transaction, batch, &run.input(), delivered)?;
    if events.is_empty() {
        return Ok(0);
    }
    let root_thread_update = event["type"] == "provider_thread.updated"
        && event["providerThread"]["id"] == run.provider_thread_id.as_str();
    if root_thread_update {
        if state.root_terminal_seen {
            if !owns_provider_thread(transaction, run)? {
                state.owner_lost = true;
                return Ok(0);
            }
        } else if !run_current(
            transaction,
            &run.thread_id,
            run.id(),
            run.attempt_id(),
            "running",
        )? {
            return Ok(0);
        }
    }
    let writer = Writer {
        command_id: None,
        event_command_id: None,
        provider_session_id: Some(&run.session_id),
    };
    let writers = vec![writer; events.len()];
    write_events(transaction, batch, &mut events, &writers)?;
    if delivered["type"] == "turn.terminal"
        && delivered["status"] == "failed"
        && delivered["failure"]["class"] == "usage_limit"
    {
        state.refresh_usage = Some(UsageRefresh::LimitReached);
    }
    let mut followed = ingest::follow_up(transaction, &run.input(), delivered, &events)?;
    if !followed.is_empty() {
        let writers = vec![writer; followed.len()];
        write_events(transaction, batch, &mut followed, &writers)?;
    }
    Ok(events.len())
}

/// `writeIfProviderThreadOwner`: the run's attempt is active and the thread's last run is this.
fn owns_provider_thread(transaction: &Transaction<'_>, run: &Run) -> rusqlite::Result<bool> {
    let current: Option<(Option<String>, Option<i64>)> = transaction
        .prepare_cached(
            "SELECT json_extract(r.payload_json, '$.activeAttemptId'), p.last_run_ordinal \
             FROM orchestration_v2_projection_provider_threads p \
             JOIN orchestration_v2_projection_runs r ON r.run_id = ?1 AND r.thread_id = p.thread_id \
             WHERE p.provider_thread_id = ?2 LIMIT 1",
        )?
        .query_row([run.id(), &run.provider_thread_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    Ok(current.is_some_and(|(attempt, ordinal)| {
        attempt.as_deref() == Some(run.attempt_id()) && ordinal == run.run["ordinal"].as_i64()
    }))
}

/// `flushIdleAssistantText`: the held snapshots due now, delivered whole.
fn flush_idle(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    run: &Run,
    state: &mut State,
) -> rusqlite::Result<()> {
    if state.idle_closed {
        return Ok(());
    }
    let now = Timestamp::now().as_millisecond();
    for event in state.filter.take_idle_flushes(now) {
        let thread = match event["type"].as_str() {
            Some("message.updated") => &event["message"]["threadId"],
            _ => &event["turnItem"]["threadId"],
        };
        // Settling the root run closed its messages; only children may still stream.
        if state.finalized && thread == run.thread_id.as_str() {
            continue;
        }
        // The held text's child may have gone to another run since it arrived.
        if !state.routing.clone().route(&event, &run.identity()) {
            continue;
        }
        ingest_delivered(transaction, batch, run, state, &event, &event)?;
        let State {
            routing, children, ..
        } = &mut *state;
        children.track(&event, true, &run.identity(), routing);
    }
    Ok(())
}

/// `writeFinalRunEvents`: the attempt, the run and its root node settled with the turn's status,
/// the provider thread idle, and the checkpoint effect, if the run is still running.
fn finalize(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    run: &Run,
    state: &mut State,
    terminal: &Value,
) -> rusqlite::Result<()> {
    if state.finalized {
        return Ok(());
    }
    state.finalized = true;
    let status = terminal["status"].as_str().unwrap_or("failed");
    let ends_children = children::ends_children(status) && !children::children_continue(terminal);
    if ends_children {
        // Its children can no longer stream.
        state.idle_closed = true;
    }
    if !run_current(
        transaction,
        &run.thread_id,
        run.id(),
        run.attempt_id(),
        "running",
    )? {
        if ends_children {
            state.children.open = children::Open::default();
        }
        return Ok(());
    }
    let completed_at = iso(Timestamp::now().as_millisecond());
    let settled = |payload: &Map<String, Value>| {
        let mut payload = payload.clone();
        payload.insert("status".into(), json!(status));
        payload.insert("completedAt".into(), json!(completed_at));
        payload
    };
    let attempt = settled(&run.attempt);
    let mut finished_run = settled(&run.run);
    finished_run.shift_remove("delegatedCompletion");
    if status == "failed" {
        finished_run.insert(
            "failure".into(),
            terminal_failure(&terminal["failure"]).into_owned(),
        );
    }
    let mut root = settled(&run.root_node);
    root.insert("checkpointScopeId".into(), json!(run.scope_id));
    let mut provider_thread = state.latest_provider_thread.clone();
    let thread_status = if terminal["threadDisposition"] == "broken" {
        "error"
    } else {
        "idle"
    };
    provider_thread.insert("status".into(), json!(thread_status));
    provider_thread.insert("updatedAt".into(), json!(completed_at));
    let run_scoped = |kind: &'static str, payload: Map<String, Value>| Domain {
        kind,
        thread_id: run.thread_id.clone(),
        run_id: Some(run.id().to_owned()),
        node_id: Some(run.root_id().to_owned()),
        provider_instance_id: Some(run.instance_id.clone()),
        occurred_at: completed_at.clone(),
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
            ("id", json!(ids::run_signal_item(run.id(), signal))),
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
    let mut events = if ends_children && !state.children.open.is_empty() {
        children::cascade(&run.owner(), &state.children.open, status, &completed_at)
    } else {
        Vec::new()
    };
    if ends_children {
        state.children.open = children::Open::default();
    }
    // `interruptLostToolCalls`: tool calls on the root thread only the lost process could end.
    if state.runtime_lost {
        let calls = stored_open_items(
            transaction,
            &run.thread_id,
            &state.children.open_root_tool_calls,
        )?;
        events.extend(
            calls
                .into_iter()
                .map(|item| lost_tool_call(run, item, &completed_at)),
        );
    }
    events.push(run_scoped("run-attempt.updated", attempt));
    if status == "interrupted" {
        // The reason Stop gave, else the provider's.
        let requested: Option<String> = transaction
            .prepare_cached(
                "SELECT json_extract(payload_json, '$.message') \
                 FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request' LIMIT 1",
            )?
            .query_row([run.thread_id.as_str(), run.id()], |row| row.get(0))
            .optional()?
            .flatten();
        let reason = requested
            .or_else(|| terminal["reason"].as_str().map(str::to_owned))
            .unwrap_or_else(|| STOPPED_BY_PROVIDER.to_owned());
        events.push(signal(
            "interrupt-result",
            json!(ids::run_signal_item(run.id(), "interrupt-request")),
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
                &run.thread_id,
                run.id(),
                run.root_id(),
                terminal,
                &completed_at,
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
            occurred_at: completed_at.clone(),
            payload: provider_thread,
            ..Domain::default()
        },
    ]);
    let writers = vec![Writer::default(); events.len()];
    write_events(transaction, batch, &mut events, &writers)?;
    if status == "completed" {
        state.refresh_usage = Some(UsageRefresh::Completed);
    }
    if matches!(status, "completed" | "interrupted" | "cancelled") {
        let command_id = format!("command:effect:checkpoint.capture:{}", run.id());
        crate::threads::effects::enqueue(
            transaction,
            &command_id,
            &run.thread_id,
            &[Effect {
                id: format!("effect:checkpoint.capture:{}", run.id()),
                request: json!({
                    "type": "checkpoint.capture",
                    "runId": run.id(),
                    "scopeId": run.scope_id,
                }),
            }],
        )?;
        state.queued_effects = true;
    }
    Ok(())
}

/// The stored rows of `ids` on the thread whose work is still open.
fn stored_open_items(
    transaction: &Transaction<'_>,
    thread_id: &str,
    ids: &[String],
) -> rusqlite::Result<Vec<Map<String, Value>>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = Value::from(ids.to_vec()).to_string();
    transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND turn_item_id IN (SELECT value FROM json_each(?2)) \
               AND status IN ('pending', 'running', 'waiting')",
        )?
        .query_map([thread_id, ids.as_str()], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map(|rows| {
            rows.into_iter()
                .filter_map(|row| serde_json::from_str(&row).ok())
                .collect()
        })
}

/// A tool call the lost process left open, interrupted.
fn lost_tool_call(run: &Run, mut item: Map<String, Value>, at: &str) -> Domain {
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

/// `endWorkLostAfterRootRun`: the subagents and root tool calls that outlived the root run die
/// with the provider's process. Each ends from its stored row, which Stop may have settled
/// meanwhile.
fn end_work_lost(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    run: &Run,
    state: &mut State,
) -> rusqlite::Result<()> {
    let at = iso(Timestamp::now().as_millisecond());
    let open = std::mem::take(&mut state.children.open);
    let root_calls = std::mem::take(&mut state.children.open_root_tool_calls);
    let decode = |row: String| serde_json::from_str::<Value>(&row).ok();
    let mut events = Vec::new();
    let tracked: Vec<String> = open.subagents.keys().cloned().collect();
    let tracked = Value::from(tracked).to_string();
    let subagents: Vec<Value> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_subagents \
             WHERE subagent_id IN (SELECT value FROM json_each(?1)) \
               AND status IN ('pending', 'running', 'waiting')",
        )?
        .query_map([tracked.as_str()], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .collect();
    for subagent in subagents {
        let id = subagent["id"].as_str().unwrap_or_default();
        let child = subagent["childThreadId"].as_str();
        let mut single = children::Open::default();
        single.subagents.insert(id.to_owned(), subagent.clone());
        if let Some(item) = open.turn_items.get(id)
            && let Some(stored) = stored_open_items(
                transaction,
                item["threadId"].as_str().unwrap_or_default(),
                &[item["id"].as_str().unwrap_or_default().to_owned()],
            )?
            .pop()
            && stored.get("type") == Some(&json!("subagent"))
        {
            single
                .turn_items
                .insert(id.to_owned(), Value::Object(stored));
        }
        if let Some(child) = child {
            let items: Vec<String> = open
                .child_turn_items
                .iter()
                .filter(|(_, item)| item["threadId"] == child)
                .map(|(id, _)| id.clone())
                .collect();
            for item in stored_open_items(transaction, child, &items)? {
                let key = item["id"].as_str().unwrap_or_default().to_owned();
                single.child_turn_items.insert(key, Value::Object(item));
            }
            single.linked_child_thread_ids.push(child.to_owned());
        }
        let nodes: Vec<String> = open
            .nodes
            .iter()
            .filter(|(node_id, node)| {
                node_id.as_str() == id || (child.is_some() && node["threadId"].as_str() == child)
            })
            .map(|(node_id, _)| node_id.clone())
            .collect();
        let nodes = Value::from(nodes).to_string();
        let stored_nodes: Vec<Value> = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_nodes \
                 WHERE node_id IN (SELECT value FROM json_each(?1)) \
                   AND status IN ('pending', 'running', 'waiting')",
            )?
            .query_map([nodes.as_str()], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(decode)
            .collect();
        for node in stored_nodes {
            let key = node["id"].as_str().unwrap_or_default().to_owned();
            single.nodes.insert(key, node);
        }
        events.extend(children::cascade(&run.owner(), &single, "failed", &at));
    }
    for call in stored_open_items(transaction, &run.thread_id, &root_calls)? {
        events.push(lost_tool_call(run, call, &at));
    }
    if events.is_empty() {
        return Ok(());
    }
    let writers = vec![Writer::default(); events.len()];
    write_events(transaction, batch, &mut events, &writers)
}
