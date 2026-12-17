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
//!
//! A delegated task's completion is not offered through an adapter in own mode: the server
//! dispatches its wake itself (`threads::delegation::follow`), so an offer that carries one,
//! which only another server could have made, is dropped.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tern_server_provider::event::OfferGuard;
use tern_server_wire::Answer;

use super::command::{Command, Kind};
use super::{Threads, thread};
use crate::turns::ids;
use crate::turns::intake::Message;

/// `CONTINUATION_MESSAGE_TEXT`.
const MESSAGE_TEXT: &str = "Background task completed.";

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
                this.continue_offer(&offer).await;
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
        if thread.archived() || thread.deleted() {
            tracing::info!(
                thread = offer.thread_id,
                provider_thread = offer.provider_thread_id,
                "a continuation's thread is archived"
            );
            offer.guard.0.clear_if_current();
            return;
        }
        // The server dispatches delegated wakes itself (`threads::delegation::follow`).
        if offer.delegated {
            tracing::warn!(
                thread = offer.thread_id,
                "a delegated task's completion offer was dropped"
            );
            return;
        }
        // `projection.messages` is read with no message ids, so it is always empty.
        let message_id = offer
            .message_id
            .clone()
            .unwrap_or_else(|| ids::allocate_message(&offer.thread_id, 1));
        let command = offer.command(message_id);
        let this = self.clone();
        let dispatch = Box::pin(async move {
            let answer = this.dispatch_command(command, None).await;
            if accepted(&answer) {
                Ok(())
            } else {
                Err(refusal(answer))
            }
        });
        if let Some(Err(error)) = offer.guard.0.dispatch_if_current(dispatch).await {
            tracing::warn!(
                thread = offer.thread_id,
                provider_thread = offer.provider_thread_id,
                %error,
                "a continuation was not dispatched"
            );
            offer.guard.0.clear_if_current();
        }
    }
}

#[cfg(test)]
mod tests {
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
