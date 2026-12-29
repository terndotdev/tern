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
//!
//! What a run decides from what it reads is `tern_server_threads_model`'s `turns::run`.

use std::collections::{HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value};
use tern_server_provider::failure::terminal_failure;
use tokio::sync::oneshot;

use tern_server_threads_model::turns::run::{
    self as decide, Derive, Outlived, Settled, ended_early, ended_early_message, snapshot_key,
};

use super::batch::{Batch, Outcome, Priority};
use super::broken;
use super::children::{self, Children, Routing};
use super::ids;
use super::ingest;
use super::stale::{attempt_under_way, stop_ended_turn};
use super::start::{run_current, write_events};
use super::stream::{Filter, Mode};
use super::write::{self, Writer};
use super::{Session, Turns};
use crate::threads::thread::iso;
use crate::unwind::{Panicked, caught, unfinished};

pub(super) use tern_server_threads_model::turns::run::Run;

#[cfg(test)]
mod tests;

/// The most snapshots a stream holds before it waits for their outcomes.
const MAX_PENDING: usize = 64;

/// What a settlement derives from the run, as the provider's ids and failures shape it.
const DERIVE: Derive = Derive {
    run_signal_item: ids::run_signal_item,
    provider_item: ids::provider_item,
    failure: |failure| terminal_failure(failure).into_owned(),
};

/// The run as stored now, for a settlement that cannot trust the state it held.
fn reload(run: &Run, transaction: &Transaction<'_>) -> rusqlite::Result<Run> {
    use super::start::payload;
    let load = |table, key, id| {
        payload(transaction, table, key, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)
    };
    Ok(Run {
        run: load("runs", "run_id", run.id())?,
        attempt: load("run_attempts", "attempt_id", run.attempt_id())?,
        root_node: load("nodes", "node_id", run.root_id())?,
        provider_thread: load(
            "provider_threads",
            "provider_thread_id",
            &run.provider_thread_id,
        )?,
        ..run.clone()
    })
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
    /// Its turn opened.
    turn_opened: bool,
    /// Its turn, when it opened after the run had ended, which is to be stopped.
    opened_late: Option<String>,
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

/// `routeEvent`: whether the run takes the event (`turns::run::route`). The terminal a turn that
/// failed to start published (`start.rs`) settles it.
fn route(state: &mut State, run: &Run, event: &Value) -> bool {
    let State {
        routing,
        children,
        failed_turn_id,
        ..
    } = state;
    decide::route(routing, children, failed_turn_id, &run.identity(), event)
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
        turn_opened: false,
        opened_late: None,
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
    let ingestion: Result<Result<(), String>, Panicked> = caught(async {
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
                Signal::Event(event) => decide::started_attempt(event),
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
            if let Some(turn) = lock(&state)
                .map_err(|error| error.to_string())?
                .opened_late
                .take()
            {
                tracing::warn!(
                    run = run.id(),
                    turn,
                    "a run's turn opened after it had ended"
                );
                // Its end comes on the stream read here.
                let (session, run) = (session.clone(), run.clone());
                tokio::spawn(async move {
                    stop_ended_turn(&session, &run.provider_thread, &turn).await;
                });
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
    })
    .await;
    drop(stream);
    drop(events);
    // A panic over an event leaves the state poisoned. The agent goes on with a turn nobody reads
    // any more, so its session is let go of, unless the turn had ended before.
    if (ingestion.is_err() || state.is_poisoned()) && under_way(&turns, &run).await {
        turns
            .end_broken_session(&session.id, broken::REPORTING)
            .await;
    }
    let unprocessed = !matches!(ingestion, Ok(Ok(())));
    let lost = session.lost.load(std::sync::atomic::Ordering::SeqCst);
    let (state, ended, finalized, broken, poisoned) = match lock(&state) {
        Ok(mut held) => {
            held.runtime_lost = lost;
            let broken = decide::broken(held.terminal.as_ref(), &held.latest_provider_thread);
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
    if ended || unprocessed {
        // A lost session or a failed write: the run would never settle.
        // Or the server let go of the session, and said why.
        let broken = session.broken.get();
        let message = broken
            .copied()
            .unwrap_or_else(|| ended_early_message(unprocessed || poisoned));
        tracing::warn!(run = run.id(), message, "a run's ingestion ended early");
        let mut terminal = ended_early(&run, message);
        if let Some(why) = broken {
            terminal["failure"] = broken::failure(why);
        }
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
                    let stored = reload(run, transaction)?;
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
    if decide::retries_continuation(status.as_deref()) {
        turns.retry_continuation_start(&run.thread_id, run.id());
    }
    // A completed run's queue starts once its checkpoint is recorded.
    if let Some(failed) = decide::queue_now(status.as_deref()) {
        let options = super::queue::Options {
            failed_run_id: failed.then(|| run.id().to_owned()),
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

/// Whether the run is still running, as stored.
async fn under_way(turns: &Arc<Turns>, run: &Arc<Run>) -> bool {
    let (db, run) = (turns.db.clone(), run.clone());
    let read = tokio::task::spawn_blocking(move || {
        db.read(|transaction| {
            run_current(
                transaction,
                &run.thread_id,
                run.id(),
                run.attempt_id(),
                "running",
            )
        })
    });
    matches!(read.await, Ok(Ok(true)))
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
    .map_err(unfinished)?
    .map_err(|error| error.to_string())
}

/// `shouldStopProviderEventIngestion` (`turns::run::should_stop`).
fn should_stop(state: &State) -> bool {
    decide::should_stop(
        state.terminal.as_ref(),
        &state.children,
        state.owner_lost,
        state.pending_work,
    )
}

/// `ingestEvent`: one event of the stream, in the caller's transaction.
fn process(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    run: &Run,
    state: &mut State,
    event: &Value,
) -> rusqlite::Result<()> {
    #[cfg(test)]
    assert!(event["panics"] != true, "synthetic panic");
    let event = decide::with_status(event);
    // Once its turn ended, `ingest_delivered` checks that the run still has the thread.
    let event = if state.root_terminal_seen {
        event
    } else {
        decide::as_run_holds(run, event)
    };
    let event: &Value = &event;
    let now = Timestamp::now().as_millisecond();
    let delivered = state.filter.filter(event, now);
    let mut stored = 0;
    if let Some(delivered) = &delivered {
        stored = ingest_delivered(transaction, batch, run, state, event, delivered)?;
    } else if let Some(item) = decide::held_streaming_item(event) {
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
    if !state.turn_opened
        && let Some(turn) = decide::opened_turn(run, event)
    {
        state.turn_opened = true;
        // Stop settles a run whose turn has not opened at once, with nothing to interrupt.
        if !attempt_under_way(transaction, run.id(), run.attempt_id())? {
            state.opened_late = Some(turn.to_owned());
        }
    }
    if decide::root_thread_update(run, event) && stored > 0 {
        state.latest_provider_thread = decide::adapter_thread(run, &event["providerThread"]);
        state.pending_work = decide::reports_pending_work(event);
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
    if decide::root_thread_update(run, event) {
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
    if decide::usage_limit_reached(delivered) {
        state.refresh_usage = Some(UsageRefresh::LimitReached);
    }
    let mut followed = ingest::follow_up(transaction, &run.input(), delivered, &events)?;
    if !followed.is_empty() {
        let writers = vec![writer; followed.len()];
        write_events(transaction, batch, &mut followed, &writers)?;
    }
    Ok(events.len())
}

/// `writeIfProviderThreadOwner`: the run's attempt is active and the thread's last run is this
/// (`turns::run::owns_provider_thread`).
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
    Ok(decide::owns_provider_thread(
        run,
        current
            .as_ref()
            .map(|(attempt, ordinal)| (attempt.as_deref(), *ordinal)),
    ))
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
        // Settling the root run closed its messages; only children may still stream.
        if decide::closed_by_settlement(run, state.finalized, &event) {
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
/// the provider thread idle, and the checkpoint effect, if the run is still running
/// (`turns::run::final_events`).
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
    let status = decide::status(terminal);
    let ends_children = decide::ends_open_children(terminal);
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
    // The child work the terminal ends is no longer the run's to track.
    let open = if ends_children {
        std::mem::take(&mut state.children.open)
    } else {
        children::Open::default()
    };
    let lost_calls = if state.runtime_lost {
        stored_open_items(
            transaction,
            &run.thread_id,
            &state.children.open_root_tool_calls,
        )?
    } else {
        Vec::new()
    };
    let interrupt_request = if status == "interrupted" {
        transaction
            .prepare_cached(
                "SELECT json_extract(payload_json, '$.message') \
                 FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request' LIMIT 1",
            )?
            .query_row([run.thread_id.as_str(), run.id()], |row| row.get(0))
            .optional()?
            .flatten()
    } else {
        None
    };
    let mut events = decide::final_events(
        run,
        Settled {
            terminal,
            latest_provider_thread: &state.latest_provider_thread,
            open: &open,
            lost_calls,
            interrupt_request,
            completed_at: &completed_at,
        },
        &DERIVE,
    );
    let writers = vec![Writer::default(); events.len()];
    write_events(transaction, batch, &mut events, &writers)?;
    if decide::refreshes_usage(status) {
        state.refresh_usage = Some(UsageRefresh::Completed);
    }
    if let Some((command_id, effect)) = decide::checkpoint(run, status) {
        crate::threads::effects::enqueue(transaction, &command_id, &run.thread_id, &[effect])?;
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
        let item = match open.turn_items.get(id) {
            Some(item) => stored_open_items(
                transaction,
                item["threadId"].as_str().unwrap_or_default(),
                &[item["id"].as_str().unwrap_or_default().to_owned()],
            )?
            .pop(),
            None => None,
        };
        let child_items = match child {
            Some(child) => {
                stored_open_items(transaction, child, &decide::child_items(&open, child))?
            }
            None => Vec::new(),
        };
        let nodes = decide::subagent_nodes(&open, id, child);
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
        events.extend(decide::end_outlived(
            run,
            Outlived {
                subagent,
                item,
                child_items,
                nodes: stored_nodes,
            },
            &at,
        ));
    }
    for call in stored_open_items(transaction, &run.thread_id, &root_calls)? {
        events.push(decide::lost_tool_call(run, call, &at));
    }
    if events.is_empty() {
        return Ok(());
    }
    let writers = vec![Writer::default(); events.len()];
    write_events(transaction, batch, &mut events, &writers)
}
