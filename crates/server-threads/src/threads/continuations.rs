//! The continuations a provider offers, ported from `ProviderContinuationService.ts`.
//!
//! When an agent's background work ends after its turn did, the provider starts a turn of its
//! own to report it (Claude buffers that turn's output until a run takes it). The adapter offers
//! a continuation with its callbacks (`OfferGuard`), and the thread gets an automatic message
//! for it: `createdBy: "agent"`, the notice the adapter gave in place of the user's text, queued
//! behind a run under way. Its run is the wake run, a run of the thread like any other, so the
//! agent's tools act as the thread's while it runs.
//!
//! - **Offers of one thread** dispatch one at a time, in the order they came.
//! - **The dispatch runs inside the adapter's check** (`dispatchIfCurrent`), so an offer the
//!   adapter no longer holds current dispatches nothing.
//! - **An archived or deleted thread** takes none: the adapter is told to drop the offer
//!   (`clearIfCurrent`), and so it is when the dispatch fails.
//! - **A run that ends before it started**, such as a queued wake the user cancelled, lets the
//!   adapter release its wake (`onRunEndedWithoutStarting`), so the thread stops waiting for the
//!   work the wake would have reported and a later one can be offered.
//!
//! A delegated task's completion is not offered through an adapter in own mode: the server
//! dispatches its wake itself (`threads::delegation::follow`), so an offer that carries one,
//! which only another server could have made, is dropped.
//!
//! Which offers a thread takes and the message each becomes are decided in
//! `tern-server-thread-plan-model`'s `threads::continuations`; this module reads the thread and
//! runs the offers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rusqlite::{OptionalExtension, Transaction};
use serde_json::Value;
use tern_server_provider::event::OfferGuard;
use tern_server_threads_model::threads::continuations::{
    self as model, Fate, offer_message, stored_notification,
};
use tern_server_threads_model::threads::work;
use tern_server_wire::Answer;

use super::command::{Command, Kind};
use super::{Threads, thread};
use crate::turns::ids;
use crate::turns::intake::Message;
use crate::unwind::caught;

/// A continuation an adapter offered (`ProviderContinuationRequest`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Offer {
    pub thread_id: String,
    pub provider_thread_id: String,
    detail: Option<String>,
    notification: Option<Value>,
    /// `message_text` delivers the message's text; the default, `adapter_buffered`, lets the
    /// adapter play the output its provider already produced.
    delivery: Option<String>,
    message_id: Option<String>,
    delegated: bool,
    /// The offer's callbacks, which its adapter keeps.
    guard: OfferGuard,
}

impl Offer {
    /// An adapter's offer: `request`, with its `guard`.
    pub fn read(request: &Value, guard: OfferGuard) -> Option<Self> {
        let text = |value: &Value| value.as_str().map(str::to_owned);
        Some(Self {
            thread_id: request["threadId"].as_str()?.to_owned(),
            provider_thread_id: text(&request["providerThreadId"]).unwrap_or_default(),
            detail: text(&request["detail"]),
            notification: request
                .get("notification")
                .filter(|notification| notification.is_object())
                .map(stored_notification),
            delivery: text(&request["delivery"]),
            message_id: text(&request["messageId"]),
            delegated: request
                .get("delegatedCompletion")
                .is_some_and(|completion| !completion.is_null()),
            guard,
        })
    }

    /// The `message.dispatch` the offer becomes.
    fn message(&self, message_id: String) -> Message {
        let decided = offer_message(
            self.detail.as_deref(),
            self.delivery.as_deref(),
            self.notification.as_ref(),
        );
        Message {
            message_id,
            text: decided.text,
            attachments: Vec::new(),
            created_by: "agent".to_owned(),
            creation_source: decided.creation_source.to_owned(),
            prepare: None,
            title_seed: None,
            queue: true,
            delivery_intent: None,
            notification: Some(decided.notification),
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
            context: None,
            limit: None,
        }
    }

    /// The command that dispatches it as `message_id`.
    fn command(&self, message_id: String) -> Command {
        Command {
            command_id: model::command_id(&message_id),
            thread_id: self.thread_id.clone(),
            kind: Kind::Message(Box::new(self.message(message_id))),
        }
    }
}

/// The offers in flight.
#[derive(Default)]
pub(crate) struct Continuations {
    /// Each thread's lock: its offers dispatch one at a time.
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Continuations {
    fn lock(&self, thread_id: &str) -> Option<Arc<tokio::sync::Mutex<()>>> {
        Some(
            self.locks
                .lock()
                .ok()?
                .entry(thread_id.to_owned())
                .or_default()
                .clone(),
        )
    }

    fn unlock(&self, thread_id: &str, lock: &Arc<tokio::sync::Mutex<()>>) {
        // The map's copy, this one and nobody waiting.
        if let Ok(mut locks) = self.locks.lock()
            && Arc::strong_count(lock) == 2
        {
            locks.remove(thread_id);
        }
    }
}

/// Whether an answer is a dispatch that went through.
fn accepted(answer: &Answer) -> bool {
    matches!(answer, Answer::Exit(Ok(_)))
}

/// Why a dispatch did not go through.
fn refusal(answer: Answer) -> String {
    match answer {
        Answer::Exit(Err(error)) => error["message"]
            .as_str()
            .map_or_else(|| error.to_string(), str::to_owned),
        Answer::Defect(defect) => defect,
        Answer::Exit(Ok(_)) => String::new(),
    }
}

impl Threads {
    /// An adapter's offer `request`, with its `guard`.
    pub fn offer_continuation(self: &Arc<Self>, request: &Value, guard: OfferGuard) {
        let Some(offer) = Offer::read(request, guard) else {
            tracing::warn!(%request, "a continuation offer could not be read");
            return;
        };
        let this = self.clone();
        tokio::spawn(async move {
            let Some(lock) = this.continuations.lock(&offer.thread_id) else {
                tracing::error!(
                    thread = offer.thread_id,
                    "the continuation registry is poisoned"
                );
                offer.guard.0.clear_if_current();
                return;
            };
            {
                let _held = lock.lock().await;
                if this.continuations.locks.is_poisoned() {
                    tracing::error!(
                        thread = offer.thread_id,
                        "the continuation registry is poisoned"
                    );
                    offer.guard.0.clear_if_current();
                    return;
                }
                // An offer nobody answers keeps the thread waiting for its work.
                if caught(this.continue_offer(&offer)).await.is_err() {
                    offer.guard.0.clear_if_current();
                }
            }
            this.continuations.unlock(&offer.thread_id, &lock);
        });
    }

    /// `dispatchContinuation`.
    async fn continue_offer(self: &Arc<Self>, offer: &Offer) {
        let (db, thread_id) = (self.db.clone(), offer.thread_id.clone());
        let stored = tokio::task::spawn_blocking(move || {
            db.read(|transaction| thread::read(transaction, &thread_id))
        })
        .await;
        let thread = match stored {
            Ok(Ok(Some(Ok(thread)))) => thread,
            _ => {
                tracing::warn!(
                    thread = offer.thread_id,
                    provider_thread = offer.provider_thread_id,
                    "a continuation's thread could not be read"
                );
                offer.guard.0.clear_if_current();
                return;
            }
        };
        match model::fate(&thread, offer.delegated) {
            Fate::Clear => {
                tracing::info!(
                    thread = offer.thread_id,
                    provider_thread = offer.provider_thread_id,
                    "a continuation's thread is archived"
                );
                offer.guard.0.clear_if_current();
                return;
            }
            Fate::Drop => {
                tracing::warn!(
                    thread = offer.thread_id,
                    "a delegated task's completion offer was dropped"
                );
                return;
            }
            Fate::Dispatch => {}
        }
        // `projection.messages` is read with no message ids, so it is always empty.
        let message_id = offer
            .message_id
            .clone()
            .unwrap_or_else(|| ids::allocate_message(&offer.thread_id, 1));
        let command = offer.command(message_id.clone());
        let this = self.clone();
        let dispatch = Box::pin(async move {
            let answer = this.dispatch_command(command, None).await;
            if accepted(&answer) {
                Ok(())
            } else {
                Err(refusal(answer))
            }
        });
        match offer.guard.0.dispatch_if_current(dispatch).await {
            Some(Ok(())) => self.release_if_never_started(offer, message_id),
            Some(Err(error)) => {
                tracing::warn!(
                    thread = offer.thread_id,
                    provider_thread = offer.provider_thread_id,
                    %error,
                    "a continuation was not dispatched"
                );
                offer.guard.0.clear_if_current();
            }
            None => {}
        }
    }

    /// `releaseIfNeverStarted`: follows the run of the continuation's message until it starts or
    /// ends, and tells the adapter when it ended before it started.
    fn release_if_never_started(self: &Arc<Self>, offer: &Offer, message_id: String) {
        let (thread_id, guard) = (offer.thread_id.clone(), offer.guard.clone());
        let mut changes = self.db.changes();
        // Waiting for a run in a held queue keeps no server alive.
        let threads = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(threads) = threads.upgrade() else {
                    return;
                };
                let (db, thread, message) =
                    (threads.db.clone(), thread_id.clone(), message_id.clone());
                drop(threads);
                let read = tokio::task::spawn_blocking(move || {
                    db.read(|transaction| message_run(transaction, &thread, &message))
                })
                .await;
                match read.map_err(|error| error.to_string()) {
                    Ok(Ok(Some((status, started)))) => {
                        if started {
                            return;
                        }
                        if work::is_terminal(&status) {
                            guard.0.run_ended_without_starting();
                            return;
                        }
                    }
                    // Another run took the message, or the thread is gone.
                    Ok(Ok(None)) => return,
                    Ok(Err(error)) => {
                        tracing::warn!(thread = thread_id, %error, "a continuation's run could not be read");
                    }
                    Err(error) => {
                        tracing::warn!(thread = thread_id, %error, "a continuation's run could not be read");
                        return;
                    }
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        });
    }
}

/// The status of the message's run and whether it started.
fn message_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
) -> rusqlite::Result<Option<(String, bool)>> {
    transaction
        .prepare_cached(
            "SELECT status, json_extract(payload_json, '$.startedAt') IS NOT NULL \
             FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1 AND json_extract(payload_json, '$.userMessageId') = ?2 \
             ORDER BY ordinal DESC LIMIT 1",
        )?
        .query_row([thread_id, message_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// An adapter's callbacks that hold every offer current.
    struct Current;

    impl tern_server_provider::event::ContinuationGuard for Current {
        fn clear_if_current(&self) {}
        fn dispatch_if_current(
            &self,
            dispatch: tern_server_provider::event::Dispatch,
        ) -> futures_util::future::BoxFuture<'static, Option<Result<(), String>>> {
            Box::pin(async move { Some(dispatch.await) })
        }
    }

    fn guard() -> OfferGuard {
        OfferGuard(Arc::new(Current))
    }

    #[test]
    fn a_buffered_wake_comes_from_the_provider_with_its_notice() {
        let offer = Offer::read(
            &json!({
                "threadId": "t",
                "providerThreadId": "p",
                "driver": "claudeAgent",
                "detail": null,
                "notification": {
                    "summary": "Command \"sleep\" finished",
                    "outcome": "completed",
                    "source": { "kind": "command" },
                },
            }),
            guard(),
        )
        .unwrap();
        let command = offer.command("m".to_owned());
        assert_eq!(command.command_id, "provider-continuation:m");
        let Kind::Message(message) = command.kind else {
            panic!("not a message");
        };
        assert_eq!(message.text, model::MESSAGE_TEXT);
        assert_eq!(
            (
                message.created_by.as_str(),
                message.creation_source.as_str()
            ),
            ("agent", "provider")
        );
        assert!(message.queue);
        assert_eq!(
            message.notification.unwrap()["source"],
            json!({ "kind": "background_command" })
        );
    }

    #[test]
    fn a_text_wake_comes_from_the_server_with_the_default_notice() {
        let offer = Offer::read(
            &json!({
                "threadId": "t",
                "providerThreadId": "p",
                "driver": "codex",
                "detail": "The command exited.",
                "delivery": "message_text",
            }),
            guard(),
        )
        .unwrap();
        let Kind::Message(message) = offer.command("m".to_owned()).kind else {
            panic!("not a message");
        };
        assert_eq!(message.text, "The command exited.");
        assert_eq!(message.creation_source, "server");
        assert_eq!(
            message.notification.unwrap(),
            json!({
                "source": { "kind": "background_task" },
                "outcome": "updated",
                "summary": "Background activity updated",
            })
        );
    }
}
