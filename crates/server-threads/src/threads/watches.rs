//! The commands that keep a thread's linked pull requests current and watched, ported from
//! `Orchestrator.ts`: `thread.pull-request.watch` (an agent's `watch_pull_request` and
//! `unwatch_pull_request`), `thread.pull-request-watch.sync` (`dispatchPullRequestWatchSync`,
//! which the watch reactor sends with what a read found, and the wake it owes),
//! `thread.pull-request-watch.checks-reopen` (after a push) and `thread.pull-request-link.sync`
//! (the sync reactor's snapshot), with their cases of the thread decider.
//!
//! What they decide of the thread and the records read is `tern-server-threads-model`'s
//! `threads::watches`; this reads them, asks whether Stop reached an agent's run, and hands a
//! sync's wake to intake with the watch state the sync proposes.
//!
//! A link's key is GitHub's (`tern_server_vcs::pull_requests::normalize_key`); only GitHub is
//! ported.

use rusqlite::Transaction;
use serde_json::{Map, Value};

use super::command::{Command, Kind};
use super::control::runs;
use super::decide::{Plan, Refusal, load};
use super::thread::{self, Thread};
use crate::turns::intake::{self, Message, Providers};
pub use tern_server_threads_model::threads::watches::{
    LinkSync, WatchEntry, WatchRequest, is_monitor_wake,
};
use tern_server_threads_model::threads::watches::{
    OwedWake, WakeContext, checks_reopen, link_sync, links_of, wake_notification,
};

#[cfg(test)]
mod tests;

/// `thread.pull-request-watch.sync`: watches read together, and the wake they owe, as the
/// message it dispatches.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchSync {
    pub entries: Vec<WatchEntry>,
    pub wake: Option<Box<Message>>,
}

/// A wake to send with a sync: its message id, text and notification, and each pull request's
/// part when it covers several.
pub struct WakeDraft {
    pub message_id: String,
    pub text: String,
    pub notification: Value,
    pub sections: Option<Vec<Value>>,
}

/// The message a wake becomes (`dispatchMessage` in `dispatchPullRequestWatchSync`): the agent's,
/// from the server, queued behind a running turn, with a monitor notice stamped with each watch.
pub fn wake_message(entries: &[WatchEntry], draft: WakeDraft) -> Message {
    let notification = wake_notification(entries, &draft.notification, draft.sections.as_deref());
    notice(draft.message_id, draft.text, notification)
}

/// What the server tells a thread's agent by itself: `text`, which the conversation shows as the
/// `notification` and which waits for the turn under way.
pub fn notice(message_id: String, text: String, notification: Value) -> Message {
    Message {
        message_id,
        text,
        attachments: Vec::new(),
        context: None,
        created_by: "agent".to_owned(),
        creation_source: "server".to_owned(),
        prepare: None,
        title_seed: None,
        queue: true,
        delivery_intent: None,
        notification: Some(notification),
        delegated_completion: None,
        restart_continuation_of: None,
        manual_continuation_of: None,
        usage_limit_continuation_of: None,
        usage_limit_recovery_request_id: None,
        switch: None,
        fork: None,
        import: None,
        fresh_context: false,
        scheduled_task_id: None,
        explicit_queue: false,
        steer: None,
        sender_thread_id: None,
        explicit_steer: None,
        limit: None,
    }
}

/// `thread.pull-request.watch`.
pub fn decide_watch(
    transaction: &Transaction<'_>,
    command: &Command,
    request: &WatchRequest,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let id = &command.thread_id;
    tern_server_threads_model::threads::watches::watch(
        &thread,
        id,
        request,
        now,
        || runs(transaction, id),
        |latest| crate::turns::steer::stop_reached(transaction, id, latest),
    )
}

/// `dispatchPullRequestWatchSync`: under the lock, the watches must still be the ones read, and a
/// wake goes only to a thread that is still active.
pub fn decide_sync(
    transaction: &Transaction<'_>,
    command: &Command,
    sync: &WatchSync,
    providers: &dyn Providers,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let owed = sync.wake.as_ref().map(|wake| OwedWake {
        notification: wake.notification.as_ref(),
    });
    let mut plan = match tern_server_threads_model::threads::watches::sync(
        thread,
        &command.thread_id,
        &sync.entries,
        owed,
        now,
    ) {
        Ok(synced) if synced.wakes => synced.plan,
        Ok(synced) => return Ok(Ok(synced.plan)),
        Err(refusal) => return Ok(Err(refusal)),
    };
    let Some(wake) = sync.wake.as_ref() else {
        return Ok(Ok(plan));
    };
    // Intake reads the proposed watch state. Only the plan may persist that
    // state, since the outer transaction can commit a receipt for a refusal.
    let decide_wake = || {
        intake::message(
            transaction,
            &command.thread_id,
            &command.command_id,
            wake,
            providers,
            now,
        )
    };
    let decided = if let Some(event) = plan.events.last()
        && let Some(projected) = &event.thread
    {
        transaction.execute_batch("SAVEPOINT watch_wake")?;
        let decided = thread::write(transaction, projected).and_then(|()| decide_wake());
        transaction.execute_batch("ROLLBACK TO watch_wake; RELEASE watch_wake")?;
        decided
    } else {
        decide_wake()
    };
    match decided? {
        Ok(message) => {
            plan.events.extend(message.events);
            plan.effects.extend(message.effects);
            plan.cancel_unsettled = message.cancel_unsettled;
            Ok(Ok(plan))
        }
        Err(refusal) => Ok(Err(refusal)),
    }
}

/// `thread.pull-request-watch.checks-reopen`: a push can start new checks, so the thread's
/// watches forget whether checks were running.
pub fn decide_checks_reopen(
    transaction: &Transaction<'_>,
    command: &Command,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    Ok(match load(transaction, &command.thread_id)? {
        Ok(thread) => checks_reopen(&thread, &command.thread_id, now),
        Err(refusal) => Err(refusal),
    })
}

/// `thread.pull-request-link.sync`: the snapshot and stack the host answered.
pub fn decide_link_sync(
    transaction: &Transaction<'_>,
    command: &Command,
    sync: &LinkSync,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    Ok(match load(transaction, &command.thread_id)? {
        Ok(thread) => link_sync(&thread, &command.thread_id, sync, now),
        Err(refusal) => Err(refusal),
    })
}

/// Decides the command if it is one of these.
pub fn decide(
    transaction: &Transaction<'_>,
    command: &Command,
    providers: &dyn Providers,
    now: i64,
) -> Option<rusqlite::Result<Result<Plan, Refusal>>> {
    Some(match &command.kind {
        Kind::PullRequestWatch(request) => decide_watch(transaction, command, request, now),
        Kind::PullRequestWatchSync(sync) => decide_sync(transaction, command, sync, providers, now),
        Kind::PullRequestWatchChecksReopen => decide_checks_reopen(transaction, command, now),
        Kind::PullRequestLinkSync(sync) => decide_link_sync(transaction, command, sync, now),
        _ => return None,
    })
}

/// What a queued wake's staleness reads of its thread: the links, and the payloads of the
/// messages that may carry a final notice; `None` when the links do not read.
fn wake_context(
    transaction: &Transaction<'_>,
    thread: &Thread,
) -> rusqlite::Result<Option<WakeContext>> {
    let Ok(links) = links_of(thread) else {
        return Ok(None);
    };
    let payloads: Vec<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_messages \
             WHERE thread_id = ?1 AND instr(payload_json, '\"watchEnded\":true') > 0",
        )?
        .query_map([thread.id()], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(WakeContext::new(links, &payloads)))
}

/// `isStalePullRequestWatchWake`: a queued wake every pull request of which moved on, which the
/// queue cancels instead of starting.
pub fn stale_wake(
    transaction: &Transaction<'_>,
    thread: &Thread,
    message: &Map<String, Value>,
) -> rusqlite::Result<bool> {
    tern_server_threads_model::threads::watches::stale_wake(message, || {
        wake_context(transaction, thread)
    })
}

/// `currentPullRequestWatchWake`: a queued wake about several pull requests, rebuilt from the
/// ones still current; `None` when it needs no change.
pub fn current_wake(
    transaction: &Transaction<'_>,
    thread: &Thread,
    message: &Map<String, Value>,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    tern_server_threads_model::threads::watches::current_wake(
        message,
        || wake_context(transaction, thread),
        |sections| {
            let wakes: Vec<tern_server_vcs::pull_requests::watch::Wake> = sections
                .into_iter()
                .map(
                    |(text, notification)| tern_server_vcs::pull_requests::watch::Wake {
                        text,
                        notification,
                    },
                )
                .collect();
            let wake = tern_server_vcs::pull_requests::watch::combine(&wakes);
            (wake.text, wake.notification)
        },
    )
}
