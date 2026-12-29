//! `startNextQueuedRun`: once nothing runs, the next queued run that is not held starts, as the
//! server's own write (no command id), with its `provider-turn.start` effect. A queue whose last
//! run failed at the provider is held instead, so the failure does not consume every waiting
//! message. A run the server broke off by a panic of its own (`broken`) holds nothing.
//!
//! It runs where upstream's does: before a message is decided (`latestRunEnded`), after
//! `queue.resume` and `queued-run.start` (`userStarted`), and after a run ends: a completed run
//! once its checkpoint is recorded, any other at once.
//!
//! Own mode starts the queued messages it takes, in their queue order: a user's, an agent's, or an
//! automatic one such as a wake. Each starts on the thread's model or on another model of the
//! thread's provider instance that the provider applies on its next turn or in a new session.
//! That change is planned through the bridge (`ProviderSwitchService.plan`), which a write cannot
//! wait on: `start_next` answers `Started::Prepare`, the caller plans it and asks again with the
//! plan (`Options::selection`).
//!
//! A run whose thread moved on while it waited, to another provider, conversation or folder, goes
//! where the thread is: its checkpoint scope, root node and attempt are written again for it
//! (`executionIdentityEvents`), and a fresh run whose reserved provider thread is no longer free
//! gets a new one. A wake is cancelled instead when it has nothing left to deliver: every pull
//! request it tells of moved on, or the provider session whose output it would show is gone. So
//! no automatic run waits forever behind a switch, holding up the queue (#1275).
//!
//! Anything else it leaves queued with a warning: a guest's message, a model change that restarts
//! the session, a requested result (the orchestration tools, not ported), and a run of a thread
//! whose model moved to a provider no message has taken the conversation to yet, which starts
//! once one has.
//!
//! What it decides of the rows read here is in `tern-server-threads-model`'s `turns::queue`: the
//! delivery order and the next run, the held runs a completed run releases, when a failure holds
//! the queue, what a model change needs, the provider thread it starts on, whether it still
//! starts where it queued and what it takes along when it does not, and the records, events and
//! effects a start writes.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tern_server_threads_model::turns::intake::pending_provider_thread;
use tern_server_threads_model::turns::queue::{
    Selection, Start, Starting, agent_message, command_id, continues, delivery_ended_run,
    drops_fork, effects, events, failed_run, held, held_events, holding_class, holds, item,
    model_selection, moved, newer_runs, next, provider_thread as chosen_provider_thread,
    provider_thread_refusal, reads_failure, refusal, released, released_sessions, releases,
    reserves, reusable, run_ordinal, selection, starting_run, starting_thread, stranded,
    system_event, unattended,
};

use super::batch::Batch;
use super::ids;
use super::intake;
use super::start::write_events;
use super::write::{Domain, Writer};
use crate::threads::control::{self, is_active, latest_executed, usage_limited};
use crate::threads::thread::{self, iso};

pub use tern_server_threads_model::turns::queue::{Options, PreparedSelection};

/// What looking at the queue did.
#[derive(Debug, Clone, PartialEq)]
pub enum Started {
    /// Nothing was written.
    No,
    /// A run started, or the queue was held.
    Yes,
    /// The next run changes the thread's model: plan the change to `target`, then ask again.
    Prepare { run_id: String, target: Value },
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

/// `canStartQueuedRun`.
fn can_start(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_threads AS thread \
             WHERE thread.thread_id = ?1 AND thread.archived_at IS NULL AND thread.deleted_at IS NULL \
               AND EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ?1 AND status = 'queued' \
                   AND json_extract(payload_json, '$.queueHeld') IS NOT 1) \
               AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ?1 AND status IN ('preparing', 'starting', 'running', 'waiting')))",
        )?
        .query_row([thread_id], |row| row.get(0))
}

/// Whether Stop reached the run.
fn stopped(transaction: &Transaction<'_>, thread_id: &str, run_id: &str) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request')",
        )?
        .query_row([thread_id, run_id], |row| row.get(0))
}

fn write_system(transaction: &Transaction<'_>, events: &mut [Domain]) -> rusqlite::Result<()> {
    let writers = vec![Writer::default(); events.len()];
    let mut batch = Batch::default();
    write_events(transaction, &mut batch, events, &writers)?;
    batch.finish(transaction)
}

/// `releaseUnattendedHolds`: a hold waits for a person to review what they queued, and nobody
/// reviews a scheduled task's or an agent's messages, so the thread's newest run completing
/// releases those, unless Stop reached it.
pub fn release_unattended_holds(
    transaction: &Transaction<'_>,
    thread_id: &str,
    completed_run_id: &str,
) -> rusqlite::Result<()> {
    let runs = control::runs(transaction, thread_id)?;
    let held = held(&runs);
    if !releases(&runs, &held, completed_run_id)
        || stopped(transaction, thread_id, completed_run_id)?
    {
        return Ok(());
    }
    let now = iso(jiff::Timestamp::now().as_millisecond());
    let mut events = Vec::new();
    for run in held {
        let message = match text(run, "userMessageId") {
            Some(id) => control::message(transaction, thread_id, id)?,
            None => None,
        };
        if unattended(message.as_ref()) {
            events.push(released(run, thread_id, &now));
        }
    }
    if !events.is_empty() {
        write_system(transaction, &mut events)?;
    }
    Ok(())
}

/// Starts the thread's next queued run, or holds its queue.
pub fn start_next(
    transaction: &Transaction<'_>,
    thread_id: &str,
    options: &Options,
) -> rusqlite::Result<Started> {
    let mut prepare = None;
    let wrote = start(transaction, thread_id, options, &mut prepare)?;
    Ok(match prepare {
        Some((run_id, target)) => Started::Prepare { run_id, target },
        None if wrote => Started::Yes,
        None => Started::No,
    })
}

fn start(
    transaction: &Transaction<'_>,
    thread_id: &str,
    options: &Options,
    prepare: &mut Option<(String, Value)>,
) -> rusqlite::Result<bool> {
    if !can_start(transaction, thread_id)? {
        return Ok(false);
    }
    let Some(Ok(app_thread)) = thread::read(transaction, thread_id)? else {
        return Ok(false);
    };
    let mut runs = control::runs(transaction, thread_id)?;
    if runs.iter().any(is_active) {
        return Ok(false);
    }
    let stored_message = |run: &Map<String, Value>| match text(run, "userMessageId") {
        Some(id) => control::message(transaction, thread_id, id),
        None => Ok(None),
    };
    let conversation = super::boundary::conversation_provider_thread(
        transaction,
        thread_id,
        app_thread.text("activeProviderThreadId"),
    )?;
    // A wake with nothing left to deliver is cancelled instead of started: every pull request it
    // tells of moved on, or the thread left the provider session whose output it would show.
    let mut target = options.queued_run_id.clone();
    while let Some(index) = next(&runs, target.as_deref()) {
        let Some(message) = stored_message(&runs[index])? else {
            break;
        };
        if !stranded(&message, &runs[index], conversation.as_ref())
            && !crate::threads::watches::stale_wake(transaction, &app_thread, &message)?
        {
            break;
        }
        let now = iso(jiff::Timestamp::now().as_millisecond());
        let mut events: Vec<Domain> =
            control::cancellation(transaction, thread_id, &runs[index], &now)?
                .iter()
                .map(crate::threads::decide::Event::domain)
                .collect();
        write_system(transaction, &mut events)?;
        runs = control::runs(transaction, thread_id)?;
        target = None;
    }
    // A wake that outlived some of its pull requests tells only the current ones.
    if let Some(index) = next(&runs, target.as_deref())
        && let Some(message) = stored_message(&runs[index])?
        && let Some(mut rebuilt) =
            crate::threads::watches::current_wake(transaction, &app_thread, &message)?
    {
        let now = iso(jiff::Timestamp::now().as_millisecond());
        rebuilt.insert("updatedAt".into(), json!(now));
        let run = &runs[index];
        let mut events = vec![system_event(
            "message.updated",
            thread_id,
            text(run, "id"),
            text(run, "rootNodeId"),
            text(run, "providerInstanceId").unwrap_or_default(),
            &now,
            rebuilt,
        )];
        write_system(transaction, &mut events)?;
    }
    let Some(stored) = next(&runs, target.as_deref()).map(|index| &runs[index]) else {
        return Ok(false);
    };
    let run_id = text(stored, "id").unwrap_or_default().to_owned();
    let leave = |why: &str| {
        tracing::warn!(
            thread = thread_id,
            run = run_id,
            "own mode leaves a queued run queued: {why}"
        );
        Ok(false)
    };
    let Some(message) = (match text(stored, "userMessageId") {
        Some(id) => control::message(transaction, thread_id, id)?,
        None => None,
    }) else {
        return leave("its message is missing");
    };
    if let Some(why) = refusal(&message, stored) {
        return leave(why);
    }
    let fresh = stored.get("freshContext") == Some(&json!(true));
    let thread_selection = app_thread
        .get("modelSelection")
        .cloned()
        .unwrap_or(Value::Null);
    let follows = control::follows_thread(&message, stored, &thread_selection);
    let model_selection = model_selection(&thread_selection, stored, follows);
    let instance = model_selection["instanceId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if usage_limited(transaction, &runs)? {
        return Ok(false);
    }
    let now = iso(jiff::Timestamp::now().as_millisecond());
    // A provider that failed would fail every waiting message too.
    let latest = latest_executed(&runs);
    let failed_run_id = failed_run(latest, options);
    let failure = match latest {
        Some(latest) if reads_failure(Some(latest), failed_run_id.as_deref()) => {
            control::root_failure(transaction, latest)?
        }
        _ => None,
    };
    let failure_class = failure.as_ref().and_then(holding_class);
    if holds(failure_class, latest, &instance) {
        write_system(transaction, &mut held_events(&runs, thread_id, &now))?;
        return Ok(true);
    }
    // `startNextQueuedRun`'s switch plan, for a change on the thread's own instance.
    let selection_event = match selection(
        &thread_selection,
        &model_selection,
        options.selection.as_ref(),
        &run_id,
    ) {
        Selection::Unchanged => None,
        Selection::Leave(why) => return leave(&why),
        Selection::Prepare => {
            *prepare = Some((run_id.clone(), model_selection.clone()));
            return Ok(false);
        }
        Selection::Apply => {
            match super::steer::selection_event(transaction, thread_id, &model_selection, &now)? {
                Ok(event) => Some(event.domain()),
                Err(_) => return leave("a thread Rust cannot write exactly"),
            }
        }
    };
    // Runs that started while it waited go first in the transcript.
    let started_ahead = {
        let mut found = false;
        for newer_run in newer_runs(&runs, stored) {
            found = transaction
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
                     WHERE thread_id = ?1 AND run_id = ?2 AND type IN ('user_message', 'notification'))",
                )?
                .query_row([thread_id, newer_run], |row| row.get(0))?;
            if found {
                break;
            }
        }
        found
    };
    let run_ordinal = run_ordinal(&runs, stored, started_ahead);
    // The conversation the thread follows now; a fresh run starts on the provider thread its
    // queue reserved, while that is still free on the thread's provider.
    let stored_thread = match text(stored, "providerThreadId") {
        Some(id) => control::provider_thread(transaction, id)?,
        None => None,
    };
    let active = conversation.filter(|_| !fresh);
    let Some(mut provider_thread) = chosen_provider_thread(fresh, follows, stored_thread, active)
    else {
        return leave("its provider thread is missing");
    };
    if fresh
        && !reserves(&provider_thread, &instance)
        && let Some(driver) = control::instance_driver(transaction, thread_id, &instance)?
    {
        provider_thread = pending_provider_thread(
            &ids::provider_thread(&driver, &format!("pending:{run_id}:fresh")),
            &driver,
            &instance,
            thread_id,
            &now,
        );
    }
    if let Some(why) = provider_thread_refusal(&provider_thread, &instance) {
        return leave(why);
    }
    if super::imported::owed_to(transaction, thread_id, &provider_thread)? {
        return leave("an imported transcript for a queued run to carry");
    }
    let root_node_id = text(stored, "rootNodeId").unwrap_or_default().to_owned();
    let scope_cwd: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(scope.payload_json, '$.cwd') \
             FROM orchestration_v2_projection_nodes AS node \
             JOIN orchestration_v2_projection_checkpoint_scopes AS scope \
               ON scope.scope_id = json_extract(node.payload_json, '$.checkpointScopeId') \
             WHERE node.node_id = ?1",
        )?
        .query_row([&root_node_id], |row| row.get(0))
        .optional()?
        .flatten();
    let attempt_id = text(stored, "activeAttemptId").unwrap_or_default();
    let attempt_instance: Option<String> = transaction
        .prepare_cached(
            "SELECT provider_instance_id FROM orchestration_v2_projection_run_attempts \
             WHERE attempt_id = ?1",
        )?
        .query_row([attempt_id], |row| row.get(0))
        .optional()?;
    let cwd = intake::workspace(transaction, &app_thread)?;

    let provider_thread_id = text(&provider_thread, "id").unwrap_or_default().to_owned();
    let start = Start {
        thread_id,
        run_id: &run_id,
        root_node_id: &root_node_id,
        instance: &instance,
        provider_thread_id: &provider_thread_id,
        run_ordinal,
        fresh,
        now: &now,
    };
    let moved = if reusable(
        scope_cwd.as_deref(),
        cwd.as_deref(),
        stored,
        &provider_thread,
        attempt_instance.as_deref(),
        &instance,
    ) {
        Vec::new()
    } else {
        let Some(cwd) = cwd else {
            return leave("its thread's project is gone");
        };
        let (Some(root), Some(attempt)) = (
            control::node(transaction, &root_node_id)?,
            control::attempt(transaction, attempt_id)?,
        ) else {
            return leave("its attempt or root node is missing");
        };
        moved(&start, root, attempt, &ids::root_scope(thread_id), &cwd)
    };
    let starting_thread = starting_thread(&start, &provider_thread, || {
        ids::provider_session(&instance, thread_id)
    });

    let model_switch = intake::model_switch_since(transaction, thread_id, &model_selection)?;
    let delegated = match message.get("delegatedCompletion") {
        Some(completion) => crate::threads::delegation::completion::wake_notification(
            transaction,
            thread_id,
            completion,
        )?,
        None => None,
    };
    let item = item(
        &start,
        &ids::message_item(text(&message, "id").unwrap_or_default()),
        &message,
        model_switch,
        delegated.as_ref(),
    );
    // A fresh run releases the session of the active provider thread when it hosts one native
    // thread (`sessionsReleasedByFreshContext`). Nobody waits on a queued start, so a session
    // that runs background work stays up; own mode reads that work for the thread as a whole.
    let mut released = Vec::new();
    if fresh && !crate::threads::records::read(transaction, thread_id)?.background_work {
        let active_session = match app_thread.text("activeProviderThreadId") {
            Some(id) => control::provider_thread(transaction, id)?
                .and_then(|active| text(&active, "providerSessionId").map(str::to_owned)),
            None => None,
        };
        released = released_sessions(
            crate::threads::records::bound_sessions(transaction, thread_id)?,
            active_session.as_deref(),
            text(&starting_thread, "providerSessionId"),
        );
    }
    // `wakeWorkStartedAt`: a continuation, such as the wake run of background work, counts its
    // work from when the run before it started, and so does an agent's message the queue drains
    // on its own; one someone started or resumed starts it again.
    let continues = continues(&message, stored)
        || (agent_message(&message)
            && match delivery_ended_run(&runs, stored, options) {
                Some(ended) => !stopped(transaction, thread_id, &ended)?,
                None => false,
            });
    let starting_run = starting_run(&start, stored, &model_selection, &runs, continues);
    // A fresh session drops a fork's pending context, unless a scheduled task sent it.
    let superseded = if drops_fork(fresh, &message) {
        super::fork::pending_transfer(transaction, thread_id)?
    } else {
        None
    };
    let mut events = events(
        &start,
        selection_event,
        superseded.as_ref(),
        &released,
        Starting {
            moved,
            provider_thread: starting_thread,
            item,
            run: starting_run,
        },
    );
    write_system(transaction, &mut events)?;
    let command_id = command_id(&run_id);
    let effects = effects(
        &command_id,
        &run_id,
        &released,
        &ids::event(thread_id, Some(&command_id), None),
    );
    crate::threads::effects::enqueue(transaction, &command_id, thread_id, &effects)?;
    Ok(true)
}

#[cfg(test)]
mod tests;
