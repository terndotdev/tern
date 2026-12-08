//! The continuations a provider offers, ported from `ProviderContinuationService.ts`.
//!
//! When an agent's background work ends after its turn did, the provider starts a turn of its
//! own to report it (Claude buffers that turn's output until a run takes it). The adapter offers
//! a continuation (`continuation.offer`, which the bridge forwards with the callbacks kept under
//! the offer's id), and the thread gets an automatic message for it: `createdBy: "agent"`, the
//! notice the adapter gave in place of the user's text, queued behind a run under way. Its run
//! is the wake run, a run of the thread like any other, so the agent's tools act as the thread's
//! while it runs.
//!
//! - **Offers of one thread** dispatch one at a time, in the order they came.
//! - **An archived or deleted thread** takes none: the adapter is told to drop the offer
//!   (`continuation.clear`), and so it is when the dispatch fails.
//! - **A guarded offer** (`dispatchIfCurrent`, as the ACP adapters make) dispatches only while
//!   the adapter still holds it current: Rust asks the bridge (`continuation.dispatchIfCurrent`),
//!   which runs the dispatch inside the adapter's check by asking Rust back
//!   (`continuation.run`).
//! - **An offer an adapter in Rust makes** carries its callbacks (`OfferGuard`): its dispatch
//!   runs inside the adapter's check directly, and a dropped offer clears it there.
//! - **A run that ends before it started**, such as a queued wake the user cancelled, lets the
//!   adapter release its wake (`continuation.endedWithoutStart`).
//!
//! A delegated task's completion offer comes from the orchestrator itself, which own mode does
//! not run (the delegation tools are not ported), so an offer that carries one is dropped.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use tern_server_provider::event::OfferGuard;
use tern_server_wire::Answer;

use super::command::{Command, Kind};
use super::{Threads, thread};
use crate::turns::ids;
use crate::turns::intake::Message;

/// `CONTINUATION_MESSAGE_TEXT`.
const MESSAGE_TEXT: &str = "Background task completed.";

/// A continuation the bridge forwarded (`ProviderContinuationRequest` without its callbacks).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Offer {
    pub id: String,
    pub thread_id: String,
    pub provider_thread_id: String,
    detail: Option<String>,
    notification: Option<Value>,
    /// `message_text` delivers the message's text; the default, `adapter_buffered`, lets the
    /// adapter play the output its provider already produced.
    delivery: Option<String>,
    message_id: Option<String>,
    delegated: bool,
    /// The adapter dispatches it only while it is current (`dispatchIfCurrent`).
    guarded: bool,
    /// The adapter wants to hear of a run that ends unstarted (`onRunEndedWithoutStarting`).
    watches_start: bool,
    /// The callbacks of an offer an adapter in Rust made, which it keeps itself.
    guard: Option<OfferGuard>,
}

/// A notification as upstream stores it: `OrchestrationV2NotificationSource` encodes a command
/// and a subagent in their legacy shapes, which older clients read.
fn stored_notification(notification: &Value) -> Value {
    let mut notification = notification.clone();
    let source = &mut notification["source"];
    match source["kind"].as_str() {
        Some("command") => *source = json!({ "kind": "background_command" }),
        Some("subagent") => {
            let mut legacy = json!({ "kind": "background_task", "work": "subagent" });
            if let Some(child) = source.get("childThreadId") {
                legacy["childThreadId"] = child.clone();
            }
            *source = legacy;
        }
        _ => {}
    }
    notification
}

impl Offer {
    /// `continuation.offer`'s parameters, or a Rust adapter's offer with its `guard` and the
    /// id it is given here.
    pub fn read(params: &Value, guard: Option<OfferGuard>) -> Option<Self> {
        let request = &params["request"];
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let id = match &guard {
            Some(_) => {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                format!("rust-{next}")
            }
            None => params["offerId"].as_str()?.to_owned(),
        };
        Some(Self {
            id,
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
            guarded: params["guarded"] == true,
            watches_start: params["watchesStart"] == true,
            guard,
        })
    }

    /// The `message.dispatch` the offer becomes.
    fn message(&self, message_id: String) -> Message {
        Message {
            message_id,
            text: self
                .detail
                .clone()
                .unwrap_or_else(|| MESSAGE_TEXT.to_owned()),
            attachments: Vec::new(),
            created_by: "agent".to_owned(),
            // Only buffered wakes come from the provider; Claude would drain an empty buffer
            // instead of prompting the text.
            creation_source: if self.delivery.as_deref() == Some("message_text") {
                "server"
            } else {
                "provider"
            }
            .to_owned(),
            prepare: None,
            title_seed: None,
            queue: true,
            delivery_intent: None,
            notification: Some(self.notification.clone().unwrap_or_else(|| {
                json!({
                    "source": { "kind": "background_task" },
                    "outcome": "updated",
                    "summary": "Background activity updated",
                })
            })),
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
            command_id: format!("provider-continuation:{message_id}"),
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
    /// The command of each guarded offer, which the bridge asks Rust to dispatch once its
    /// adapter holds the offer current.
    guarded: Mutex<HashMap<String, Command>>,
}

impl Continuations {
    fn lock(&self, thread_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(thread_id.to_owned())
            .or_default()
            .clone()
    }

    fn unlock(&self, thread_id: &str, lock: &Arc<tokio::sync::Mutex<()>>) {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        // The map's copy, this one and nobody waiting.
        if Arc::strong_count(lock) == 2 {
            locks.remove(thread_id);
        }
    }

    fn guarded(&self) -> std::sync::MutexGuard<'_, HashMap<String, Command>> {
        self.guarded.lock().unwrap_or_else(PoisonError::into_inner)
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
    /// `continuation.offer` from the bridge, or an offer an adapter in Rust made with its
    /// `guard`.
    pub fn offer_continuation(self: &Arc<Self>, params: &Value, guard: Option<OfferGuard>) {
        let Some(offer) = Offer::read(params, guard) else {
            tracing::warn!(%params, "a continuation offer could not be read");
            return;
        };
        let this = self.clone();
        tokio::spawn(async move {
            let lock = this.continuations.lock(&offer.thread_id);
            {
                let _held = lock.lock().await;
                this.continue_offer(&offer).await;
            }
            this.continuations.unlock(&offer.thread_id, &lock);
        });
    }

    /// `continuation.run` from the bridge: the guarded offer's dispatch, which its adapter found
    /// current.
    pub async fn run_guarded_continuation(self: &Arc<Self>, offer_id: &str) -> Answer {
        let command = self.continuations.guarded().remove(offer_id);
        match command {
            Some(command) => self.dispatch_command(command, None).await,
            None => Answer::Defect(format!("No continuation {offer_id} is waiting.")),
        }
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
                self.tell_offer("continuation.clear", offer);
                return;
            }
        };
        if thread.archived() || thread.deleted() {
            tracing::info!(
                thread = offer.thread_id,
                provider_thread = offer.provider_thread_id,
                "a continuation's thread is archived"
            );
            self.tell_offer("continuation.clear", offer);
            return;
        }
        if offer.delegated {
            tracing::warn!(
                thread = offer.thread_id,
                "a delegated task's completion offer was dropped"
            );
            self.tell_offer("continuation.release", offer);
            return;
        }
        // `projection.messages` is read with no message ids, so it is always empty.
        let message_id = offer
            .message_id
            .clone()
            .unwrap_or_else(|| ids::allocate_message(&offer.thread_id, 1));
        let command = offer.command(message_id.clone());
        let dispatched = if let Some(guard) = &offer.guard {
            let this = self.clone();
            let dispatch = Box::pin(async move {
                let answer = this.dispatch_command(command, None).await;
                if accepted(&answer) {
                    Ok(())
                } else {
                    Err(refusal(answer))
                }
            });
            match guard.0.dispatch_if_current(dispatch).await {
                Some(Ok(())) => Ok(true),
                Some(Err(error)) => Err(error),
                None => Ok(false),
            }
        } else if offer.guarded {
            self.continuations
                .guarded()
                .insert(offer.id.clone(), command);
            let asked = self
                .turns
                .ask_running_bridge(
                    "continuation.dispatchIfCurrent",
                    json!({ "offerId": offer.id }),
                )
                .await;
            self.continuations.guarded().remove(&offer.id);
            match asked {
                Ok(Some(answer)) if answer["dispatched"] == true => Ok(true),
                Ok(Some(_)) => Ok(false),
                Ok(None) => Err("the provider bridge is not running".to_owned()),
                Err(error) => Err(error),
            }
        } else {
            let answer = self.dispatch_command(command, None).await;
            if accepted(&answer) {
                Ok(true)
            } else {
                Err(refusal(answer))
            }
        };
        match dispatched {
            Ok(true) if offer.watches_start => {
                self.watch_continuation_start(offer.clone(), message_id);
            }
            Ok(_) => self.tell_offer("continuation.release", offer),
            Err(error) => {
                tracing::warn!(
                    thread = offer.thread_id,
                    provider_thread = offer.provider_thread_id,
                    %error,
                    "a continuation was not dispatched"
                );
                self.tell_offer("continuation.clear", offer);
            }
        }
    }

    /// `releaseIfNeverStarted`: follows the run the continuation's message made until it ends,
    /// and tells the adapter when it ended before it started.
    fn watch_continuation_start(self: &Arc<Self>, offer: Offer, message_id: String) {
        let this = self.clone();
        tokio::spawn(async move {
            let mut changes = this.db.changes();
            let mut run_id: Option<String> = None;
            loop {
                let (db, thread_id, message, known) = (
                    this.db.clone(),
                    offer.thread_id.clone(),
                    message_id.clone(),
                    run_id.clone(),
                );
                let read = tokio::task::spawn_blocking(move || {
                    db.read(|transaction| {
                        continuation_run(transaction, &thread_id, &message, known.as_deref())
                    })
                })
                .await;
                match read {
                    Ok(Ok(Some((id, status, started)))) => {
                        run_id = Some(id);
                        if matches!(
                            status.as_str(),
                            "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
                        ) {
                            let method = if started {
                                "continuation.release"
                            } else {
                                "continuation.endedWithoutStart"
                            };
                            this.tell_offer(method, &offer);
                            return;
                        }
                    }
                    // A replayed command made no run of its own.
                    Ok(Ok(None)) if run_id.is_none() => {
                        this.tell_offer("continuation.release", &offer);
                        return;
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(thread = offer.thread_id, %error, "a continuation's run could not be read");
                        return;
                    }
                    Err(_) => return,
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        });
    }

    /// Tells the adapter what became of an offer: the Rust adapter that keeps it, or the
    /// bridge when it still runs.
    fn tell_offer(self: &Arc<Self>, method: &'static str, offer: &Offer) {
        if let Some(guard) = &offer.guard {
            // ACP's offers set no `onRunEndedWithoutStarting`; a released offer needs nothing.
            if method == "continuation.clear" {
                guard.0.clear_if_current();
            }
            return;
        }
        let (turns, offer_id) = (self.turns.clone(), offer.id.clone());
        tokio::spawn(async move {
            turns
                .notify_running_bridge(method, json!({ "offerId": offer_id }))
                .await;
        });
    }
}

/// The run of the continuation's message, by its id once known: its id, status and whether it
/// started.
fn continuation_run(
    transaction: &rusqlite::Transaction<'_>,
    thread_id: &str,
    message_id: &str,
    run_id: Option<&str>,
) -> rusqlite::Result<Option<(String, String, bool)>> {
    use rusqlite::OptionalExtension;
    let row = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
    match run_id {
        Some(run_id) => transaction
            .prepare_cached(
                "SELECT run_id, status, json_extract(payload_json, '$.startedAt') IS NOT NULL \
                 FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND run_id = ?2",
            )?
            .query_row([thread_id, run_id], row)
            .optional(),
        None => transaction
            .prepare_cached(
                "SELECT run_id, status, json_extract(payload_json, '$.startedAt') IS NOT NULL \
                 FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
                 AND json_extract(payload_json, '$.userMessageId') = ?2 \
                 ORDER BY ordinal DESC LIMIT 1",
            )?
            .query_row([thread_id, message_id], row)
            .optional(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffered_wake_comes_from_the_provider_with_its_notice() {
        let offer = Offer::read(
            &json!({
                "offerId": "7",
                "watchesStart": true,
                "request": {
                    "threadId": "t",
                    "providerThreadId": "p",
                    "driver": "claudeAgent",
                    "detail": null,
                    "notification": {
                        "summary": "Command \"sleep\" finished",
                        "outcome": "completed",
                        "source": { "kind": "command" },
                    },
                },
            }),
            None,
        )
        .unwrap();
        assert!(offer.watches_start && !offer.guarded);
        let command = offer.command("m".to_owned());
        assert_eq!(command.command_id, "provider-continuation:m");
        let Kind::Message(message) = command.kind else {
            panic!("not a message");
        };
        assert_eq!(message.text, MESSAGE_TEXT);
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
                "offerId": "8",
                "request": {
                    "threadId": "t",
                    "providerThreadId": "p",
                    "driver": "codex",
                    "detail": "The command exited.",
                    "delivery": "message_text",
                },
            }),
            None,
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
