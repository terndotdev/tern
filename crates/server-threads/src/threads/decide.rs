//! The decisions' reads: what each command reads of a thread in its transaction, which
//! `tern-server-threads-model`'s `threads::decide` decides from (`Orchestrator.ts`'s
//! `dispatchThreadMutation`, `dispatchThreadVisit`, the `thread.delete` and `thread.archive`
//! cases of `dispatchOnce`, and `ThreadDeletion.ts`'s `planThreadDeletion`).
//!
//! The events archive and delete add for the thread's runs and delegated cohorts read the store
//! too, so they go into the decided plan here, after the thread's own event. A delete, archive
//! or unarchive takes the thread's side chats with it (`Cascade`).

use rusqlite::Transaction;

use super::command::{Command, Kind};
use super::records;
use super::thread::{self, Thread, parse_millis};
use serde_json::{Value, json};
use tern_protocol::command::BACKGROUND_WORK_REFUSAL;
use tern_server_projection::shell::rows::{Filter, Location};
use tern_server_store::Snapshot;
use tern_server_threads_model::threads::decide::{
    Facts, Mutation, QueuedRun, SPLICE_AT, deletion, detaching, running, side_chat_follows,
    user_queued_runs,
};

pub use tern_server_threads_model::threads::decide::{
    detach_effect, detached_event, end_watches, limit_recovery_with, thread_event, unreadable,
};
pub use tern_server_threads_model::threads::plan::{
    Cascade, Effect, Event, Plan, Refusal, not_applied, not_applied_yet,
};

pub(super) type Decided = Result<Plan, Refusal>;

/// Reads the thread a command names.
pub(crate) fn load(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Result<Thread, Refusal>> {
    Ok(match thread::read(transaction, thread_id)? {
        None => Err(Refusal::Missing),
        Some(thread) => thread.map_err(unreadable),
    })
}

/// The latest run's completion time as the thread's shell reports it (`getThreadShell`).
fn latest_run_completed_at(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Result<Option<i64>, Refusal>> {
    let snapshot = Snapshot::owned(transaction);
    let shells = tern_server_projection::shell::threads(
        &snapshot,
        &Filter {
            thread_id: Some(thread_id),
            location: Location::Any,
            thread_ids: None,
            include_deleted: true,
        },
    )?;
    let Ok(shells) = shells else {
        return Ok(Err(not_applied(
            "a thread whose shell Rust does not read yet",
            "the shell's unported rows",
        )));
    };
    let shell = shells
        .threads
        .iter()
        .chain(&shells.archived_threads)
        .find(|shell| shell["id"].as_str() == Some(thread_id));
    Ok(Ok(shell
        .and_then(|shell| shell["latestRunCompletedAt"].as_str())
        .and_then(parse_millis)))
}

pub fn decide(
    transaction: &Transaction<'_>,
    command: &Command,
    now: i64,
) -> rusqlite::Result<Decided> {
    match &command.kind {
        Kind::Visit {
            visited_at,
            opened,
            search_query,
        } => Ok(match load(transaction, &command.thread_id)? {
            Ok(thread) => tern_server_threads_model::threads::decide::visit(
                &command.thread_id,
                &thread,
                visited_at,
                *opened,
                search_query.as_deref(),
                now,
            ),
            Err(refusal) => Err(refusal),
        }),
        Kind::Delete { only_if_unused } => delete(transaction, command, *only_if_unused, now),
        Kind::Archive | Kind::Unarchive => archive(transaction, command, now),
        _ => mutate(transaction, command, now),
    }
}

/// The command upstream derives for a side chat its parent's command takes with it.
fn for_side_chat(command: &Command, side_chat: &str) -> Command {
    Command {
        command_id: format!("{}:side-chat:{side_chat}", command.command_id),
        thread_id: side_chat.to_owned(),
        kind: command.kind.clone(),
    }
}

/// The `thread.archive` and `thread.unarchive` case of `dispatchOnce`: side chats live inside
/// their parent, so they follow it (`side_chat_follows`), and archive leaves a side chat still
/// waiting on delegated tasks active.
fn archive(
    transaction: &Transaction<'_>,
    command: &Command,
    now: i64,
) -> rusqlite::Result<Decided> {
    let side_chats = records::live_side_chats(transaction, &command.thread_id)?;
    let archived_at = |thread_id: &str| -> rusqlite::Result<Option<i64>> {
        Ok(thread::read(transaction, thread_id)?
            .and_then(Result::ok)
            .and_then(|thread| thread.millis("archivedAt")))
    };
    let parent_archived_at = archived_at(&command.thread_id)?;
    let mut plan = match mutate(transaction, command, now)? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let archiving = matches!(command.kind, Kind::Archive);
    for side_chat in side_chats {
        let follows = side_chat_follows(archiving, archived_at(&side_chat)?, parent_archived_at);
        if !follows
            || (archiving && records::read(transaction, &side_chat)?.running_delegated_tasks)
        {
            continue;
        }
        let derived = for_side_chat(command, &side_chat);
        match mutate(transaction, &derived, now)? {
            Ok(side_chat_plan) => plan.cascade.push(Cascade {
                command_id: derived.command_id,
                thread_id: derived.thread_id,
                plan: side_chat_plan,
            }),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    Ok(Ok(plan))
}

/// The command as `dispatchThreadMutation` decides it.
fn mutation(kind: &Kind) -> Mutation<'_> {
    match kind {
        Kind::MetadataUpdate {
            title,
            regenerate_title,
            limit_recovery,
        } => Mutation::MetadataUpdate {
            title: title.as_deref(),
            regenerate_title: *regenerate_title,
            limit_recovery: limit_recovery.as_ref().map(Option::as_ref),
        },
        Kind::Archive => Mutation::Archive,
        Kind::Unarchive => Mutation::Unarchive,
        Kind::Pin { order_key } => Mutation::Pin {
            order_key: order_key.as_deref(),
        },
        Kind::Unpin => Mutation::Unpin,
        Kind::PinReorder { order_key } => Mutation::PinReorder { order_key },
        Kind::ActiveReorder { order_key } => Mutation::ActiveReorder { order_key },
        Kind::MarkUnread => Mutation::MarkUnread,
        Kind::RuntimeModeSet { runtime_mode } => Mutation::RuntimeModeSet { runtime_mode },
        Kind::InteractionModeSet { interaction_mode } => {
            Mutation::InteractionModeSet { interaction_mode }
        }
        Kind::Settle {
            expected_latest_run_id,
            settled_at,
        } => Mutation::Settle {
            expected_latest_run_id: expected_latest_run_id.as_deref(),
            settled_at: settled_at.as_deref(),
        },
        Kind::Unsettle {
            restore_unsettled_at,
        } => Mutation::Unsettle {
            restore_unsettled_at: restore_unsettled_at.as_ref().map(Option::as_deref),
        },
        Kind::Snooze { snoozed_until } => Mutation::Snooze { snoozed_until },
        Kind::Unsnooze => Mutation::Unsnooze,
        Kind::ModelSelectionSet {
            model_selection,
            plan,
            expected_selection,
        } => Mutation::ModelSelectionSet {
            model_selection,
            plan: plan.as_ref(),
            expected_selection: expected_selection.as_ref(),
        },
        Kind::Visit { .. }
        | Kind::Delete { .. }
        | Kind::Create(_)
        | Kind::Message(_)
        | Kind::RuntimeRequestRespond { .. }
        | Kind::Stop { .. }
        | Kind::InterruptRun { .. }
        | Kind::SubagentStop { .. }
        | Kind::QueueResume { .. }
        | Kind::QueuedRunCancel { .. }
        | Kind::PromoteToSteer { .. }
        | Kind::CheckpointRollback { .. }
        | Kind::RollbackFail { .. }
        | Kind::QueuedRunEdit { .. }
        | Kind::BackgroundWorkSettle { .. }
        | Kind::DeliveryFail { .. }
        | Kind::AutoSettle { .. }
        | Kind::PullRequestWatch(_)
        | Kind::PullRequestWatchSync(_)
        | Kind::PullRequestWatchChecksReopen
        | Kind::PullRequestLinkSync(_)
        | Kind::Fork(_) => {
            unreachable!("decided elsewhere")
        }
    }
}

/// What `dispatchThreadMutation` reads for the command: only what its kind decides from.
fn facts(
    transaction: &Transaction<'_>,
    id: &str,
    mutation: &Mutation<'_>,
    thread: Thread,
) -> rusqlite::Result<Facts> {
    let work = records::read(transaction, id)?;
    let mut facts = Facts::new(thread, work);
    if matches!(mutation, Mutation::Settle { .. } | Mutation::Snooze { .. }) {
        for run in facts.work.runs.iter().filter(|run| run.status == "queued") {
            let message = match &run.user_message_id {
                Some(message_id) => records::message(transaction, id, message_id)?,
                None => None,
            };
            facts.queued.push(QueuedRun {
                id: run.id.clone(),
                message,
            });
        }
    }
    if matches!(mutation, Mutation::Settle { .. }) && !running(&facts.work) {
        facts.awaited_background_work = records::awaited_background_work(
            transaction,
            id,
            facts.thread.text("activeProviderThreadId"),
            &facts.work.runs,
        )?;
    }
    if matches!(mutation, Mutation::Snooze { .. }) {
        let user_runs = user_queued_runs(&facts.queued);
        if !user_runs.is_empty() {
            facts.queue_held = queue_held(transaction, id, &user_runs)?;
        }
    }
    if let Mutation::MetadataUpdate {
        limit_recovery: Some(Some(_)),
        ..
    } = mutation
    {
        let runs = super::control::runs(transaction, id)?;
        let run = super::control::latest_executed(&runs)
            .filter(|run| run.get("status").and_then(Value::as_str) == Some("failed"));
        if let Some(run) = run {
            facts.failure = super::control::root_failure(transaction, run)?;
            facts.failed_run = Some(run.clone());
        }
    }
    if mutation.detaches() {
        facts.bound_sessions = records::bound_sessions(transaction, id)?;
    }
    if mutation.guards_background_work() {
        let detached = detaching(mutation, &facts.bound_sessions);
        let ends = records::ends_background_work(
            transaction,
            id,
            detached.iter().map(|session| &*session.id),
        )?;
        facts.ends_background_work = ends.then_some(BACKGROUND_WORK_REFUSAL);
    }
    if matches!(mutation, Mutation::MarkUnread) {
        facts.latest_run_completed_at = latest_run_completed_at(transaction, id)?;
    }
    if let Mutation::ModelSelectionSet {
        plan: Some(selection),
        ..
    } = mutation
        && !selection.instance_changed
        && selection.release.is_empty()
    {
        facts.running_turn_session = records::running_turn_session(transaction, id)?;
    }
    Ok(facts)
}

/// Whether a usage limit holds the user's queued runs: the latest executed run failed, and the
/// limit holds the queue for each run's instance. User work waiting behind it cannot start until
/// the reset or the user acts.
fn queue_held(
    transaction: &Transaction<'_>,
    id: &str,
    user_runs: &[&str],
) -> rusqlite::Result<bool> {
    let runs = super::control::runs(transaction, id)?;
    let mut held = super::control::latest_executed(&runs)
        .is_some_and(|run| run.get("status") == Some(&json!("failed")));
    for queued in runs.iter().filter(|run| {
        run.get("id")
            .and_then(Value::as_str)
            .is_some_and(|run_id| user_runs.contains(&run_id))
    }) {
        if !held {
            break;
        }
        let instance = queued.get("providerInstanceId").and_then(Value::as_str);
        held = super::control::usage_limit_holds_queue(transaction, id, &runs, instance)?;
    }
    Ok(held)
}

/// `dispatchThreadMutation` for the commands own mode applies. Archive also cancels queued and
/// preparing runs and disposes delegated cohorts, events that read the store.
fn mutate(transaction: &Transaction<'_>, command: &Command, now: i64) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let id = &command.thread_id;
    let mutation = mutation(&command.kind);
    let facts = facts(transaction, id, &mutation, thread)?;
    let mut plan = match tern_server_threads_model::threads::decide::mutate(
        &command.command_id,
        id,
        &mutation,
        &facts,
        now,
    ) {
        Ok(plan) => plan,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if let Mutation::Archive = mutation {
        let now_iso = thread::iso(now);
        let detached = plan.events.split_off(SPLICE_AT);
        plan.events.extend(super::control::archive_cancellation(
            transaction,
            id,
            &now_iso,
        )?);
        if facts.work.cohorts() {
            let runs = super::delegation::completion::runs_after(transaction, id, &plan.events)?;
            super::delegation::completion::dispose_cohorts(
                transaction,
                id,
                &runs,
                super::delegation::completion::Disposal::Archive,
                &now_iso,
                &mut plan.events,
            )?;
        }
        plan.events.extend(detached);
    }
    Ok(Ok(plan))
}

/// The `thread.delete` case of `dispatchOnce` and `planThreadDeletion`.
fn delete(
    transaction: &Transaction<'_>,
    command: &Command,
    only_if_unused: bool,
    now: i64,
) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let work = records::read(transaction, &command.thread_id)?;
    if only_if_unused {
        let messages: bool = transaction
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_messages \
                 WHERE thread_id = ?1)",
            )?
            .query_row([&command.thread_id], |row| row.get(0))?;
        if !work.runs.is_empty() || messages {
            return Ok(Ok(Plan::default()));
        }
    }
    let side_chats = records::live_side_chats(transaction, &command.thread_id)?;
    let mut plan = match plan_deletion(transaction, &thread, &work, &command.command_id, now)? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(Err(refusal)),
    };
    // Side chats live inside their parent, so deleting it takes them too.
    for side_chat in side_chats {
        let derived = for_side_chat(command, &side_chat);
        let side_chat_thread = match load(transaction, &side_chat)? {
            Ok(thread) => thread,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let side_chat_work = records::read(transaction, &side_chat)?;
        match plan_deletion(
            transaction,
            &side_chat_thread,
            &side_chat_work,
            &derived.command_id,
            now,
        )? {
            Ok(side_chat_plan) => plan.cascade.push(Cascade {
                command_id: derived.command_id,
                thread_id: derived.thread_id,
                plan: side_chat_plan,
            }),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    // A continuation would hold off the purge, and a late title would bring text back.
    plan.cancel_unsettled = Some((
        &["provider-runtime.continue", "thread-title.generate"],
        "Thread deleted.".to_owned(),
    ));
    Ok(Ok(plan))
}

/// `planThreadDeletion` for a thread with no work in flight; the project delete runs it too. The
/// thread's runs are cancelled and its delegated cohorts disposed after its own event.
pub fn plan_deletion(
    transaction: &Transaction<'_>,
    thread: &Thread,
    work: &records::Work,
    command_id: &str,
    now: i64,
) -> rusqlite::Result<Decided> {
    let attachment_ids = match records::attachment_ids(transaction, thread.id())? {
        records::Attachments::Ids(ids) => ids,
        records::Attachments::NotApplied(what, pr) => return Ok(Err(not_applied(what, pr))),
    };
    let sessions = records::bound_sessions(transaction, thread.id())?;
    let mut plan = match deletion(thread, &sessions, &attachment_ids, command_id, now) {
        Ok(plan) => plan,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let now_iso = thread::iso(now);
    let detached = plan.events.split_off(SPLICE_AT);
    plan.events.extend(super::control::deletion_cancellation(
        transaction,
        thread.id(),
        &now_iso,
    )?);
    // Its delegated tasks' results go nowhere now; the projected cancellation keeps a disposed
    // cohort from reviving its run.
    if work.cohorts() {
        let runs =
            super::delegation::completion::runs_after(transaction, thread.id(), &plan.events)?;
        super::delegation::completion::dispose_cohorts(
            transaction,
            thread.id(),
            &runs,
            super::delegation::completion::Disposal::Delete,
            &now_iso,
            &mut plan.events,
        )?;
    }
    plan.events.extend(detached);
    Ok(Ok(plan))
}

#[cfg(test)]
mod tests;
